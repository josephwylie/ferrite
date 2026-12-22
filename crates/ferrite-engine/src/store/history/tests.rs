//! The pages of a log are the log: for any log and any cut of it, the
//! outline and the pages, loaded newest first, show what one replay of the
//! whole log shows, in Blocks, in the Subagents and in state.

use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityLimits, AgentInfo, AgentKey, AgentStatus, ExecutionEvent,
    Subject, TranscriptCoverage,
};
use ferrite_core::progress::{Phase, ProgressEvent};
use ferrite_core::provider::Provider;
use ferrite_core::transcript::Compacted;
use ferrite_core::wake::{Outcome, Source, Wake};
use ferrite_core::{
    checkout::WorkspaceBinding, FileEdit, Hunk, SessionEvent, ThreadId, ToolResult, TurnOutcome,
};

use super::*;
use crate::store::compat_tests::scratch;
use crate::store::revive_tests::{write_thread, Rng};
use crate::store::{CompletionFacts, Store, ThreadWriter};
use std::collections::BTreeSet;

/// One Subject as the writer below makes it up.
#[derive(Default)]
struct Speaker {
    /// The key its next lines use, and any it was known by before.
    key: Option<AgentKey>,
    items: Vec<String>,
    running: Vec<String>,
    settled: Vec<String>,
    background: Vec<String>,
}

/// A Thread made up line by line, with the shapes that cross a cut: results
/// that land long after their call, work in the background, retractions,
/// repeated messages, Subagents renamed halfway, rewinds and resets.
pub(super) struct World {
    writer: ThreadWriter,
    rng: Rng,
    minted: u64,
    main: Speaker,
    agents: Vec<Speaker>,
    prompts: Vec<String>,
}

impl World {
    pub(super) fn write(store: &Store, seed: u64, turns: usize) -> ThreadId {
        let binding = WorkspaceBinding::Main {
            checkout: "/fixture/repo".into(),
        };
        let (id, writer) = store.create(Provider::Claude, None, binding).unwrap();
        let mut world = Self {
            writer,
            rng: Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            minted: 0,
            main: Speaker::default(),
            agents: Vec::new(),
            prompts: Vec::new(),
        };
        world.event(SessionEvent::Init {
            session_id: "s-0".into(),
            model: "m-0".into(),
        });
        for _ in 0..turns {
            world.turn();
        }
        // The last turn is still running, and so may its Subagents be.
        world.prompt();
        for _ in 0..world.rng.below(30) {
            world.step();
        }
        world.writer.flush_fully().unwrap();
        id
    }

    fn event(&mut self, event: SessionEvent) {
        let took = (matches!(
            event,
            SessionEvent::ToolCompleted { .. }
                | SessionEvent::Activity(
                    ActivityEvent::Content {
                        event: ExecutionEvent::ToolCompleted { .. },
                        ..
                    } | ActivityEvent::MainContent {
                        event: ExecutionEvent::ToolCompleted { .. },
                        ..
                    }
                )
        ))
        .then(|| std::time::Duration::from_millis(self.rng.below(5000)));
        self.writer.record_event(&event, took).unwrap();
    }

    fn mint(&mut self, kind: &str) -> String {
        self.minted += 1;
        format!("{kind}-{}", self.minted)
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.rng.below(100) < percent
    }

    fn pick(&mut self, from: &[String]) -> Option<String> {
        let at = self.rng.below(from.len().max(1) as u64) as usize;
        from.get(at).cloned()
    }

    fn prompt(&mut self) {
        if self.chance(70) {
            let at = format!("7:{:02} pm", self.rng.below(60));
            self.writer.record_clock(&at).unwrap();
        }
        let text = self.rng.text(40);
        if self.chance(15) {
            let wake = Wake {
                text,
                outcome: Outcome::Updated,
                summary: self.rng.text(12),
                source: Source::Subagents,
            };
            self.writer.record_wake(&wake).unwrap();
        } else {
            self.writer.record_prompt(&text).unwrap();
        }
        if self.chance(90) {
            let id = self.mint("prompt");
            self.writer
                .record_prompt_observation("7:31 pm", Some(&id))
                .unwrap();
            self.prompts.push(id);
        }
    }

    fn turn(&mut self) {
        self.prompt();
        for _ in 0..3 + self.rng.below(25) {
            self.step();
        }
        let outcome = self.outcome();
        self.main.running.clear();
        self.event(SessionEvent::TurnEnded {
            outcome,
            cost_usd: Some(0.01),
        });
        self.completed(&Subject::Main);
        // Subagents go on between turns, and results come late.
        for _ in 0..self.rng.below(4) {
            self.step_of(true);
        }
        match self.rng.below(24) {
            0..=2 if !self.prompts.is_empty() => {
                let back = self.rng.below(self.prompts.len().min(4) as u64) as usize;
                let at = self.prompts.len() - 1 - back;
                let prompt = self.prompts[at].clone();
                self.prompts.truncate(at);
                self.writer.record_rewind(&prompt, back as u64 + 1).unwrap();
            }
            3 => {
                let session_id = self.mint("reset");
                self.event(SessionEvent::ConversationReset { session_id });
                self.main = Speaker::default();
                self.agents.clear();
                self.prompts.clear();
            }
            4 => self.event(SessionEvent::ModelChanged {
                model: "m-2".into(),
            }),
            5 => self.event(SessionEvent::Closed {
                reason: "exited".into(),
            }),
            _ => {}
        }
    }

    /// The Server usually times a turn it saw end.
    fn completed(&mut self, subject: &Subject) {
        if self.chance(80) {
            let elapsed_ms = self.rng.below(10_000);
            self.writer
                .record_completion(
                    subject,
                    &CompletionFacts {
                        elapsed_ms,
                        completed_at: "7:41 pm".into(),
                        input_tokens: Some(3),
                        output_tokens: None,
                        account: ferrite_core::account::Account::Cli,
                    },
                )
                .unwrap();
        }
    }

    fn outcome(&mut self) -> TurnOutcome {
        match self.rng.below(5) {
            0 => TurnOutcome::Interrupted,
            1 => TurnOutcome::Error("failed".into()),
            _ => TurnOutcome::Completed,
        }
    }

    fn step(&mut self) {
        let agents = !self.agents.is_empty() && self.chance(40);
        self.step_of(agents);
    }

    fn step_of(&mut self, agents: bool) {
        if self.rng.below(12) == 0 {
            return self.identity();
        }
        if !agents || self.agents.is_empty() {
            let mut main = std::mem::take(&mut self.main);
            self.say(&mut main);
            self.main = main;
            return;
        }
        let at = self.rng.below(self.agents.len() as u64) as usize;
        let mut agent = std::mem::take(&mut self.agents[at]);
        if self.rng.below(8) == 0 {
            let state = [
                AgentStatus::Working,
                AgentStatus::Idle,
                AgentStatus::Interrupted,
                AgentStatus::Failed,
                AgentStatus::Shutdown,
            ][self.rng.below(5) as usize];
            let key = agent.key.clone().unwrap();
            if state != AgentStatus::Working {
                agent.running.clear();
                agent.background.clear();
            }
            let subject = Subject::Subagent(key.clone());
            self.event(SessionEvent::Activity(ActivityEvent::Status { key, state }));
            if state != AgentStatus::Working && self.chance(50) {
                self.completed(&subject);
            }
        } else if self.rng.below(20) == 0 {
            // Its provider says how much of it there is to see, or that it
            // is none of this Thread's.
            let key = agent.key.clone().unwrap();
            let event = match self.rng.below(5) {
                0 => {
                    agent.running.clear();
                    ActivityEvent::Detached { key }
                }
                at => ActivityEvent::Coverage {
                    key,
                    coverage: [
                        TranscriptCoverage::Unavailable,
                        TranscriptCoverage::ToolActivity,
                        TranscriptCoverage::Partial,
                        TranscriptCoverage::Complete,
                    ][at as usize - 1],
                },
            };
            self.event(SessionEvent::Activity(event));
        } else {
            self.say(&mut agent);
        }
        self.agents[at] = agent;
    }

    /// A Subagent appears, or is found to be known by another name.
    fn identity(&mut self) {
        let known = self.agents.len() as u64;
        if known == 0 || self.chance(50) {
            let id = self.mint("agent");
            let key = AgentKey::new(Provider::Claude, "root", &id);
            if self.chance(80) {
                let mut info = AgentInfo::new(key.clone());
                info.parent = Some(Subject::Main);
                info.name = Some(self.rng.text(8));
                self.event(SessionEvent::Activity(ActivityEvent::Discovered(info)));
            }
            self.agents.push(Speaker {
                key: Some(key),
                ..Speaker::default()
            });
            return;
        }
        let at = self.rng.below(known) as usize;
        let from = self.agents[at].key.clone().unwrap();
        // Usually a name not used yet, now and then another Subagent's.
        let to = if known > 1 && self.chance(30) {
            let other = (at + 1) % self.agents.len();
            let to = self.agents[other].key.clone().unwrap();
            self.agents.remove(at);
            to
        } else {
            let id = self.mint("native");
            let to = AgentKey::new(Provider::Claude, "root", &id);
            self.agents[at].key = Some(to.clone());
            to
        };
        self.event(SessionEvent::Activity(ActivityEvent::Alias { from, to }));
    }

    fn put(&mut self, who: &Speaker, item: Option<String>, event: ExecutionEvent) {
        let event = match &who.key {
            Some(key) => ActivityEvent::Content {
                key: key.clone(),
                id: item,
                event,
            },
            None => ActivityEvent::MainContent { id: item, event },
        };
        self.event(SessionEvent::Activity(event));
    }

    fn start(&mut self, who: &mut Speaker, name: &str, input: serde_json::Value) {
        let id = self.mint("call");
        who.running.push(id.clone());
        let item = self.chance(50).then(|| id.clone());
        let started = ExecutionEvent::ToolStarted {
            id,
            name: name.into(),
            input,
        };
        self.put(who, item.clone(), started.clone());
        if self.chance(15) {
            self.put(who, item, started);
        }
    }

    fn say(&mut self, who: &mut Speaker) {
        let running = self.pick(&who.running);
        let main = who.key.is_none();
        match self.rng.below(31) {
            0..=4 => self.stream(who),
            5 | 6 => self.message(who),
            7..=11 => {
                let command = self.rng.text(12);
                self.start(who, "Bash", serde_json::json!({ "command": command }));
            }
            12..=15 => self.settle(who, running),
            16 => {
                if let Some(id) = running {
                    let text = self.rng.text(60);
                    self.put(who, None, ExecutionEvent::ToolOutputDelta { id, text });
                }
            }
            17 => self.settle_late(who),
            18 => self.take_back(who),
            19 => self.progress(who),
            20 => {
                let replace = self.chance(50);
                let input = serde_json::json!({ "title": "t", "html": "<p>", "replace": replace });
                self.start(who, "mcp__ferrite__show_visual", input);
            }
            21 => {
                let input = serde_json::json!({ "next": ["Commit"] });
                self.start(who, "mcp__ferrite__next_steps", input);
            }
            22 if main => self.summarize(who),
            23 if main => self.steer_or_deny(who, running),
            22 | 23 => {
                let item = self.mint("brief");
                let text = self.rng.text(30);
                self.put(who, Some(item), ExecutionEvent::Prompt { text });
            }
            24 => self.end(who),
            25 => self.report(who, running),
            26 => self.reason(who),
            27 => self.edit(who, running),
            28 => self.reason_as_one(who),
            29 => self.recall(who),
            _ => self.count(who),
        }
    }

    /// One item, streamed, sometimes settled by its whole text.
    fn stream(&mut self, who: &mut Speaker) {
        let thinking = self.chance(40);
        let item = self.mint(if thinking { "thought" } else { "item" });
        for _ in 0..1 + self.rng.below(5) {
            let mut text = self.rng.text(120);
            if !thinking && self.chance(10) {
                text.push_str("\n```rust\nlet x = 1;\n```\n");
            }
            let delta = if thinking {
                ExecutionEvent::ThinkingDelta { text }
            } else {
                ExecutionEvent::TextDelta { text }
            };
            self.put(who, Some(item.clone()), delta);
            if self.chance(40) {
                self.phase(who, Phase::Thinking, "");
            }
        }
        if self.chance(30) {
            self.restate(who, &item);
        }
        if self.chance(50) {
            self.put(who, None, ExecutionEvent::ContentBoundary);
        }
        who.items.push(item);
    }

    /// The whole of what `item` streamed.
    fn restate(&mut self, who: &Speaker, item: &str) {
        let text = self.rng.text(120);
        let whole = if item.starts_with("thought") {
            ExecutionEvent::ThinkingSnapshot { text }
        } else {
            ExecutionEvent::TextSnapshot { text }
        };
        self.put(who, Some(item.to_owned()), whole);
    }

    /// A whole message, which a provider may send again, now or much later.
    fn message(&mut self, who: &mut Speaker) {
        if self.chance(20) {
            let sent = who.items.iter().filter(|item| item.starts_with("message"));
            let sent: Vec<_> = sent.cloned().collect();
            if let Some(item) = self.pick(&sent) {
                let text = "sent again".into();
                return self.put(who, Some(item), ExecutionEvent::Text { text });
            }
        }
        let item = self.mint("message");
        let text = self.rng.text(120);
        self.put(
            who,
            Some(item.clone()),
            ExecutionEvent::Text { text: text.clone() },
        );
        if self.chance(40) {
            self.put(who, Some(item.clone()), ExecutionEvent::Text { text });
        }
        who.items.push(item);
    }

    /// A call ends, or goes on in the background.
    fn settle(&mut self, who: &mut Speaker, running: Option<String>) {
        if let Some(id) = running {
            let background = self.chance(25);
            if background {
                who.background.push(id.clone());
            }
            who.running.retain(|call| *call != id);
            who.settled.push(id.clone());
            self.finish(who, id, background);
        }
    }

    /// What went on in the background ends.
    fn settle_late(&mut self, who: &mut Speaker) {
        if let Some(id) = self.pick(&who.background) {
            who.background.retain(|call| *call != id);
            self.finish(who, id, false);
        }
    }

    fn take_back(&mut self, who: &mut Speaker) {
        let recent = who.items.len().saturating_sub(3);
        if let Some(item) = self.pick(&who.items[recent..]) {
            let streamed = item.starts_with("item") || item.starts_with("thought");
            if streamed && self.chance(40) {
                return self.restate(who, &item);
            }
            self.put(who, None, ExecutionEvent::Retract { ids: vec![item] });
        }
    }

    /// How the turn goes: it waits, retries or compacts.
    fn progress(&mut self, who: &mut Speaker) {
        match self.rng.below(4) {
            0 => self.phase(who, Phase::Waiting, "a limit"),
            1 => self.phase(who, Phase::Retrying, ""),
            2 => self.phase(who, Phase::Working, ""),
            _ => {
                self.phase(who, Phase::Compacting, "");
                if self.chance(50) {
                    self.phase(who, Phase::Working, "");
                }
                if self.chance(70) {
                    let before = Some(self.rng.below(90_000));
                    self.put(
                        who,
                        None,
                        ExecutionEvent::Progress {
                            event: ProgressEvent::Compacted(Compacted {
                                before,
                                ..Compacted::default()
                            }),
                        },
                    );
                }
            }
        }
    }

    fn summarize(&mut self, who: &mut Speaker) {
        let ids = [self.pick(&who.settled), self.pick(&who.running)];
        self.event(SessionEvent::ToolSummary {
            ids: ids.into_iter().flatten().collect(),
            summary: "did things".into(),
        });
    }

    fn steer_or_deny(&mut self, who: &mut Speaker, running: Option<String>) {
        if self.chance(40) {
            self.prompt();
        } else if let Some(id) = running {
            who.running.retain(|call| *call != id);
            who.settled.push(id.clone());
            self.event(SessionEvent::ToolDenied { id });
        }
    }

    /// A turn ends that no prompt of the operator's began.
    fn end(&mut self, who: &mut Speaker) {
        let outcome = self.outcome();
        if who.key.is_some() {
            who.running.clear();
            let ended = ExecutionEvent::TurnEnded {
                outcome,
                cost_usd: None,
            };
            self.put(who, None, ended);
            self.completed(&Subject::Subagent(who.key.clone().unwrap()));
        } else {
            self.event(SessionEvent::Activity(ActivityEvent::BackgroundTurnEnded {
                outcome,
                cost_usd: None,
            }));
        }
    }

    /// A call says how it goes, now and then once it is over.
    fn report(&mut self, who: &mut Speaker, running: Option<String>) {
        let id = match self.chance(80) {
            true => running,
            false => self.pick(&who.settled),
        };
        if let Some(id) = id {
            let words = self.rng.text(20);
            let event = ProgressEvent::Tool {
                id,
                message: if self.chance(60) {
                    words
                } else {
                    String::new()
                },
                elapsed_ms: self.chance(60).then(|| self.rng.below(9000)),
            };
            self.put(who, None, ExecutionEvent::Progress { event });
        }
    }

    /// A reasoning summary, whose parts stream and settle by number.
    fn reason(&mut self, who: &mut Speaker) {
        let item_id = self.mint("reasoning");
        for summary_index in 0..1 + self.rng.below(3) {
            for snapshot in [false, false, true] {
                if self.chance(70) {
                    let part = ExecutionEvent::ReasoningSummaryPart {
                        item_id: item_id.clone(),
                        summary_index,
                        text: self.rng.text(20),
                        snapshot,
                    };
                    self.put(who, Some(item_id.clone()), part);
                }
            }
        }
        who.items.push(item_id);
    }

    /// An edit's diff, as it is made or once it is.
    fn edit(&mut self, who: &mut Speaker, running: Option<String>) {
        let id = match self.chance(60) {
            true => running,
            false => self.pick(&who.settled),
        };
        if let Some(id) = id {
            let hunk = Hunk {
                old_start: 1,
                old_lines: 1,
                new_start: 1,
                new_lines: 1,
                lines: vec!["-a".into(), format!("+{}", self.rng.text(20))],
                section: None,
            };
            let edits = vec![FileEdit {
                path: "src/lib.rs".into(),
                hunks: vec![hunk],
            }];
            self.put(who, None, ExecutionEvent::FileChanges { id, edits });
        }
    }

    /// A reasoning summary streamed as one item, in numbered parts.
    fn reason_as_one(&mut self, who: &mut Speaker) {
        let item = self.mint("summary");
        for summary_index in 0..1 + self.rng.below(3) {
            for _ in 0..1 + self.rng.below(3) {
                let text = self.rng.text(30);
                let delta = ExecutionEvent::ReasoningSummaryDelta {
                    text,
                    summary_index,
                };
                self.put(who, Some(item.clone()), delta);
            }
        }
        who.items.push(item);
    }

    /// What a Subagent said and did before this Thread heard of it.
    fn recall(&mut self, who: &mut Speaker) {
        let Some(key) = who.key.clone() else {
            return;
        };
        let call = self.mint("past-call");
        let started = ExecutionEvent::ToolStarted {
            id: call.clone(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "ls" }),
        };
        let finished = ExecutionEvent::ToolCompleted {
            id: call,
            output: self.rng.text(20),
            is_error: false,
            result: ToolResult::Opaque,
        };
        let ended = ExecutionEvent::TurnEnded {
            outcome: self.outcome(),
            cost_usd: None,
        };
        let text = self.rng.text(40);
        let said = ExecutionEvent::Text { text };
        for event in [started, finished, said, ended] {
            if self.chance(60) {
                let (key, id) = (key.clone(), Some(self.mint("past")));
                let event = ActivityEvent::HistoryContent { key, id, event };
                self.event(SessionEvent::Activity(event));
            }
        }
    }

    /// What the turn has used.
    fn count(&mut self, who: &mut Speaker) {
        let (input_tokens, output_tokens) = (self.rng.below(900), self.rng.below(900));
        let usage = ExecutionEvent::TokenUsage {
            total_tokens: self.rng.below(100_000),
            input_tokens,
            cached_input_tokens: 0,
            output_tokens,
            reasoning_output_tokens: 0,
            context_window: self.chance(50).then_some(200_000),
        };
        self.put(who, None, usage);
    }

    fn finish(&mut self, who: &Speaker, id: String, background: bool) {
        let result = if background {
            ToolResult::Background { task: "b-1".into() }
        } else {
            ToolResult::Opaque
        };
        let finished = ExecutionEvent::ToolCompleted {
            id,
            output: self.rng.text(60),
            is_error: self.chance(20),
            result,
        };
        self.put(who, None, finished);
    }

    fn phase(&mut self, who: &Speaker, phase: Phase, detail: &str) {
        self.put(
            who,
            None,
            ExecutionEvent::Progress {
                event: ProgressEvent::Phase {
                    phase,
                    detail: detail.into(),
                },
            },
        );
    }
}

/// Cut one log several ways.
fn check(store: &Store, id: ThreadId, seed: u64) -> usize {
    let few = ActivityLimits {
        max_children: 3,
        blocks_per_subject: 12,
        content_bytes_per_subject: 64 * 1024,
        dedup_ids_per_subject: 256,
    };
    let mut pages = 0;
    let mut replays = None;
    for (piece, page) in [(1, 1), (300, 1), (300, 2_000), (2_000, 9_000)] {
        let history = read(store, id, Cuts { page, piece });
        let replays = replays.get_or_insert_with(|| {
            [ActivityLimits::NONE, few].map(|limits| (limits, history.replay(limits).unwrap()))
        });
        let (_, whole) = &replays[0];
        for (limits, least) in &*replays {
            let report = history.compare(whole, least, *limits).unwrap();
            if let Some(first) = report.differences.first() {
                let whats = report.differences.iter().map(|it| &it.what);
                panic!(
                    "seed {seed}, pieces of {piece}, pages of {page}, {} Blocks at most: \
                     {:?}, the first\n{}",
                    limits.blocks_per_subject,
                    whats.collect::<Vec<_>>(),
                    first.detail
                );
            }
            pages += report.pages;
        }
    }
    pages
}

/// What a real log holds, by the tags its lines carry: `Record`'s, then the
/// observation's, the execution's and the report's within it.
const KINDS: &[&str] = &[
    "init",
    "model_changed",
    "conversation_reset",
    "prompt",
    "wake",
    "prompt_observation",
    "clock",
    "rewind",
    "closed",
    "handover",
    "text",
    "thinking",
    "tool_started",
    "tool_output",
    "tool_completed",
    "tool_summary",
    "tool_denied",
    "turn_diff",
    "turn_ended",
    "run_state",
    "completion_observation",
    "token_usage",
    "context_usage",
    "usage_details",
    "context_details",
    "progress.phase",
    "progress.plan",
    "progress.plan_steps",
    "progress.plan_settled",
    "progress.task",
    "progress.tasks_snapshot",
    "progress.background",
    "progress.background_snapshot",
    "activity.discovered",
    "activity.status",
    "activity.coverage",
    "activity.detached",
    "activity.alias",
    "activity.background_turn_ended",
    "activity.completion_observation",
    "activity.main_content.text_delta",
    "activity.main_content.thinking_delta",
    "activity.main_content.reasoning_summary_delta",
    "activity.main_content.reasoning_summary_part",
    "activity.main_content.text",
    "activity.main_content.text_snapshot",
    "activity.main_content.thinking_snapshot",
    "activity.main_content.content_boundary",
    "activity.main_content.retract",
    "activity.main_content.tool_started",
    "activity.main_content.tool_output_delta",
    "activity.main_content.file_changes",
    "activity.main_content.tool_completed",
    "activity.main_content.token_usage",
    "activity.main_content.progress.tool",
    "activity.main_content.progress.compacted",
    "activity.content.text_delta",
    "activity.content.reasoning_summary_delta",
    "activity.content.prompt",
    "activity.content.tool_started",
    "activity.content.file_changes",
    "activity.content.tool_completed",
    "activity.content.turn_ended",
    "activity.content.retract",
    "activity.history_content.text",
    "activity.history_content.tool_started",
    "activity.history_content.tool_completed",
    "activity.history_content.turn_ended",
];

fn kinds_in(store: &Store, id: ThreadId) -> Vec<String> {
    let log = std::fs::read_to_string(store.log_path(id)).unwrap();
    let lines = log.lines().skip(1);
    lines
        .map(|line| {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            let mut kind = line["type"].as_str().unwrap().to_owned();
            let mut within = &line;
            while let Some(next) = ["observation", "event"]
                .iter()
                .find_map(|at| within.get(at))
            {
                kind = format!("{kind}.{}", next["kind"].as_str().unwrap());
                within = next;
            }
            kind
        })
        .collect()
}

fn read(store: &Store, id: ThreadId, cuts: Cuts) -> History {
    History::read(id, File::open(store.log_path(id)).unwrap(), cuts).unwrap()
}

fn pages_show_the_whole_log(seeds: std::ops::Range<u64>) {
    let mut pages = 0;
    let mut kinds = BTreeSet::new();
    for seed in seeds {
        let store = Store::open(scratch(&format!("history-{seed}"))).unwrap();
        let id = World::write(&store, seed, 4 + seed as usize % 24);
        pages += check(&store, id, seed);
        kinds.extend(kinds_in(&store, id));
        if seed % 8 == 0 {
            let id = write_thread(&store, seed, 60);
            pages += check(&store, id, seed);
            kinds.extend(kinds_in(&store, id));
        }
    }
    assert!(pages > 1000, "the logs were barely cut: {pages} pages");
    let missing: Vec<_> = KINDS
        .iter()
        .filter(|kind| !kinds.contains(**kind))
        .collect();
    assert!(missing.is_empty(), "no log has any {missing:?}");
}

#[test]
fn pages_loaded_newest_first_show_what_a_full_replay_shows() {
    pages_show_the_whole_log(0..10);
}

/// The same property over more seeds, for rarer interleavings.
#[test]
#[ignore = "soak: the full seed sweep"]
fn pages_loaded_newest_first_show_what_a_full_replay_shows_across_many_seeds() {
    pages_show_the_whole_log(0..500);
}

/// A Thread that says each of `items` around a call, cut so that a page
/// holds one of them.
struct Told {
    store: Store,
    id: ThreadId,
    writer: ThreadWriter,
}

impl Told {
    fn new(name: &str, items: &[&str]) -> Self {
        let store = Store::open(scratch(name)).unwrap();
        let binding = WorkspaceBinding::Main {
            checkout: "/fixture/repo".into(),
        };
        let (id, writer) = store.create(Provider::Claude, None, binding).unwrap();
        let mut told = Self { store, id, writer };
        for item in items {
            told.main(
                None,
                ExecutionEvent::ToolStarted {
                    id: format!("before {item}"),
                    name: "Bash".into(),
                    input: serde_json::json!({ "command": "ls" }),
                },
            );
            let text = (*item).to_owned();
            told.main(Some(item), ExecutionEvent::TextDelta { text });
        }
        told
    }

    fn main(&mut self, id: Option<&str>, event: ExecutionEvent) {
        let id = id.map(str::to_owned);
        let event = SessionEvent::Activity(ActivityEvent::MainContent { id, event });
        self.writer.record_event(&event, None).unwrap();
    }

    fn history(&mut self) -> History {
        self.writer.flush_fully().unwrap();
        read(&self.store, self.id, Cuts { page: 1, piece: 1 })
    }
}

/// What Main says, a line for each row that says something.
fn said(activity: &Activity) -> Vec<String> {
    let blocks = activity.view().main().transcript().blocks();
    let said = blocks.iter().filter_map(|block| block.markdown.as_deref());
    said.map(|text| text.trim().to_owned()).collect()
}

fn next(history: &History, activity: &Activity) -> Option<Page> {
    let at = activity.next_page(&Subject::Main)?;
    history.page(&Subject::Main, at).unwrap()
}

/// A log grows under an Activity that has asked for its next page, and a
/// retraction joins what is on both sides of that page's end.
#[test]
fn a_place_that_later_lines_ran_across_has_no_page() {
    let mut told = Told::new("history-grown", &["one", "two", "three"]);
    let before = told.history();
    let mut activity = Activity::open(ActivityLimits::default(), before.opening().unwrap());
    assert_eq!(said(&activity), ["three"]);

    let ids = vec!["two".into()];
    told.main(None, ExecutionEvent::Retract { ids });
    let grown = told.history();
    assert_eq!(next(&grown, &activity), None);

    // The log as it was read first still answers.
    while let Some(page) = next(&before, &activity) {
        assert!(!activity.prepend(page).rejected);
    }
    assert_eq!(said(&activity), ["one", "two", "three"]);

    let mut afresh = Activity::open(ActivityLimits::default(), grown.opening().unwrap());
    while let Some(page) = next(&grown, &afresh) {
        assert!(!afresh.prepend(page).rejected);
    }
    assert_eq!(said(&afresh), ["one", "three"]);
}

#[test]
fn an_activity_takes_only_the_page_it_asks_for() {
    let mut told = Told::new("history-joins", &["one", "two", "three"]);
    let history = told.history();
    let mut activity = Activity::open(ActivityLimits::default(), history.opening().unwrap());
    let mut older = Vec::new();
    let mut ahead = Activity::open(ActivityLimits::default(), history.opening().unwrap());
    while let Some(page) = next(&history, &ahead) {
        older.push(page.clone());
        ahead.prepend(page);
    }

    let gap = older.pop().unwrap();
    assert!(activity.prepend(gap).rejected, "it leaves a gap");
    let page = older.remove(0);
    assert!(!activity.prepend(page.clone()).rejected);
    let held = activity.view().main().transcript().blocks().to_vec();
    assert!(activity.prepend(page).rejected, "it is here already");
    let newest = history
        .page(&Subject::Main, PageAt::Newest)
        .unwrap()
        .unwrap();
    assert!(activity.prepend(newest).rejected, "Main shows its newest");
    assert_eq!(activity.view().main().transcript().blocks(), held);
}

/// More calls run across a page's start than its limits hold records. None
/// of them shows there, so nothing says history is gone, and the page before
/// is still offered.
#[test]
fn rows_a_page_only_holds_fall_away_unsaid() {
    let items: Vec<String> = (0..40).map(|at| format!("item {at}")).collect();
    let items: Vec<&str> = items.iter().map(String::as_str).collect();
    let mut told = Told::new("history-held", &items);
    let limits = ActivityLimits {
        blocks_per_subject: 4,
        ..ActivityLimits::NONE
    };
    let history = told.history();
    let mut activity = Activity::open(limits, history.opening().unwrap());
    assert_eq!(said(&activity), ["item 39"]);
    let older = next(&history, &activity).expect("the page before is still there");
    assert!(!activity.prepend(older).rejected);
    assert_eq!(said(&activity), ["item 38", "item 39"]);
}

/// Where the front fell away, a run that crossed it may begin later than the
/// log's. The run after it may not.
#[test]
fn only_the_run_that_crosses_what_fell_away_may_begin_later() {
    let mut told = Told::new("history-runs", &["a\n\nb\n\nc", "d\n\ne\n\nf"]);
    let whole = told.history().replay(ActivityLimits::NONE).unwrap();
    let whole = whole.view().main().transcript().blocks();
    let left = 2;
    let shown = whole[left..].to_vec();
    let differ = |shown: &[_], fell| check::differences(whole, left, shown, fell).len();
    assert_eq!(differ(&shown, true), 0);
    assert_eq!(differ(&shown, false), 2, "b and c, had nothing fallen away");

    let mut parted = shown;
    let last = parted.last_mut().unwrap();
    last.markdown_run = Some(last.id);
    assert_eq!(differ(&parted, true), 1, "f no longer goes on from e");
}

/// Blocks fell away, and the Subject says so in two places. Nothing else it
/// says may differ for that.
#[test]
fn what_fell_away_excuses_only_saying_so() {
    let mut told = Told::new("history-dropped", &["one", "two"]);
    let whole = told.history().replay(ActivityLimits::NONE).unwrap();
    let whole = check::state(whole.view().main(), &Default::default());
    let mut excused = whole.clone();
    check::say_dropped(&mut excused);
    let excused: Vec<_> = excused
        .iter()
        .zip(&whole)
        .filter(|(excused, whole)| excused != whole)
        .map(|((name, value), _)| (*name, value.as_str()))
        .collect();
    assert_eq!(
        excused,
        [("coverage", "Partial"), ("earlier_dropped", "true")]
    );
}

/// Pages may keep more Blocks than a replay under the same limits, never
/// fewer.
#[test]
fn fewer_blocks_than_a_replay_keeps_differ() {
    let mut told = Told::new("history-fewer", &["one", "two"]);
    let history = told.history();
    let limits = ActivityLimits {
        blocks_per_subject: 2,
        ..ActivityLimits::NONE
    };
    let whole = history.replay(ActivityLimits::NONE).unwrap();
    let differ = |least| {
        let report = history.compare(&whole, least, limits).unwrap();
        let whats = report.differences.into_iter().map(|it| it.what);
        whats.collect::<Vec<_>>()
    };
    let least = history.replay(limits).unwrap();
    assert_eq!(differ(&least), Vec::<String>::new());

    let text = "three".to_owned();
    told.main(Some("three"), ExecutionEvent::TextDelta { text });
    let longer = told.history().replay(ActivityLimits::NONE).unwrap();
    assert_eq!(differ(&longer), ["Main: fewer Blocks than the log"]);
}

//! A Thread made up line by line, with the shapes that cross a cut.

use ferrite_core::activity::{
    ActivityEvent, AgentInfo, AgentKey, AgentStatus, ExecutionEvent, Subject, TranscriptCoverage,
};
use ferrite_core::checkout::WorkspaceBinding;
use ferrite_core::progress::{Phase, ProgressEvent};
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::Handed;
use ferrite_core::transcript::{Compacted, Input};
use ferrite_core::wake::{Outcome, Source, Wake};
use crate::store::ResumePoint;
use ferrite_core::{FileEdit, Hunk, SessionEvent, ThreadId, ToolResult, TurnOutcome};

use crate::store::revive_tests::Rng;
use crate::store::{Store, ThreadWriter};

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

/// What it makes up: results that land long after their call, work in the background, retractions,
/// repeated messages, Subagents renamed halfway, rewinds and resets.
pub(crate) struct World {
    writer: ThreadWriter,
    rng: Rng,
    minted: u64,
    main: Speaker,
    agents: Vec<Speaker>,
    prompts: Vec<String>,
    /// The prompts no agent has read, each with its id.
    held: Vec<(String, String)>,
}

impl World {
    pub(crate) fn write(store: &Store, seed: u64, turns: usize) -> ThreadId {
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
            held: Vec::new(),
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
        world.writer.write_fully().unwrap();
        id
    }

    fn event(&mut self, event: SessionEvent) {
        let result = match &event {
            SessionEvent::ToolCompleted { result, .. }
            | SessionEvent::Activity(
                ActivityEvent::Content {
                    event: ExecutionEvent::ToolCompleted { result, .. },
                    ..
                }
                | ActivityEvent::MainContent {
                    event: ExecutionEvent::ToolCompleted { result, .. },
                    ..
                },
            ) => Some(result),
            _ => None,
        };
        // A call that goes on in the background has no time yet.
        let ended = result.filter(|result| !matches!(result, ToolResult::Background { .. }));
        let took = ended.map(|_| std::time::Duration::from_millis(self.rng.below(5000)));
        self.writer.record_event(&event, took).unwrap();
    }

    fn input(&mut self, input: Input) {
        self.writer.record_input(&input).unwrap();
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
            self.input(Input::ClockObservation { at });
        }
        if !self.held.is_empty() && self.chance(60) {
            let at = self.rng.below(self.held.len() as u64) as usize;
            let (id, text) = self.held.remove(at);
            self.writer.record_sent(&id, &text).unwrap();
            self.observed(id);
            return;
        }
        let text = self.rng.text(40);
        if self.chance(15) {
            let wake = Wake {
                text,
                outcome: Outcome::Updated,
                summary: self.rng.text(12),
                source: Source::Subagents,
            };
            self.input(Input::Wake(wake));
        } else {
            self.writer.record_prompt(&text).unwrap();
        }
        if self.chance(90) {
            let id = self.mint("prompt");
            self.observed(id);
        }
    }

    fn observed(&mut self, id: String) {
        self.writer
            .record_prompt_observation("7:31 pm", Some(&id))
            .unwrap();
        self.prompts.push(id);
    }

    /// A prompt is accepted, or something becomes of one no agent has read.
    fn queue(&mut self) {
        let to = Handed {
            provider: [Provider::Claude, Provider::Codex][self.rng.below(2) as usize],
            session: self.chance(50).then(|| "s-0".into()),
        };
        let what = self.rng.below(6);
        if self.held.is_empty() || what < 3 {
            let (id, text) = (self.mint("held"), self.rng.text(20));
            let last = self.held.len().saturating_sub(self.rng.below(3) as usize);
            let replaced = if self.chance(20) { self.held.split_off(last) } else { Vec::new() };
            let replaces = replaced.into_iter().map(|(id, _)| id).collect();
            let to = self.chance(40).then_some(to);
            self.writer.hold_prompt(&id, &text, replaces, to).unwrap();
            self.held.push((id, text));
            return;
        }
        let at = self.rng.below(self.held.len() as u64) as usize;
        let id = self.held[at].0.clone();
        match what {
            3 => drop(self.writer.hand_prompt(&id, to).unwrap()),
            4 => self.writer.let_go_prompts(vec![id], Some(to)),
            _ => {
                self.held.remove(at);
                self.writer.let_go_prompts(vec![id], None);
            }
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
                let dropped = back as u64 + 1;
                self.input(Input::Rewind { prompt, dropped });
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
            6 => {
                let (from, to) = (Provider::Claude, Provider::Codex);
                self.writer.record_handover(from, to, None).unwrap();
            }
            7 | 8 => {
                let session = self.mint("session");
                let point = ResumePoint {
                    session,
                    at: self.chance(60).then(|| "entry".into()),
                    fork: self.chance(50),
                    drops: None,
                };
                self.writer.record_resume_at(&point).unwrap();
            }
            9 | 10 => {
                let session_id = self.mint("session");
                let model = "m-3".into();
                self.event(SessionEvent::Init { session_id, model });
            }
            _ => {}
        }
    }

    /// The Server usually times a turn it saw end.
    fn completed(&mut self, subject: &Subject) {
        if self.chance(80) {
            let elapsed_ms = self.rng.below(10_000);
            let completed_at = "7:41 pm".to_owned();
            let input_tokens = Some(3);
            self.input(match subject {
                Subject::Main => Input::CompletionObservation {
                    elapsed_ms,
                    completed_at,
                    input_tokens,
                    output_tokens: None,
                    account: Some(ferrite_core::account::Account::Cli),
                },
                Subject::Subagent(_) => Input::Event(SessionEvent::Activity(
                    ActivityEvent::CompletionObservation {
                        subject: subject.clone(),
                        elapsed_ms,
                        completed_at,
                        input_tokens,
                        output_tokens: None,
                    },
                )),
            });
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
        if self.chance(10) {
            self.queue();
        }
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
        match self.rng.below(32) {
            0..=4 => self.stream(who),
            5 | 6 => self.message(who),
            7..=11 => {
                let command = match self.chance(30) {
                    true => "cargo test".into(),
                    false => self.rng.text(12),
                };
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
            30 => self.start(who, "TodoWrite", serde_json::json!({ "todos": [] })),
            _ => self.count(who),
        }
    }

    /// One item, streamed, sometimes settled by its whole text.
    fn stream(&mut self, who: &mut Speaker) {
        let item = self.mint("item");
        let thinking = self.chance(40);
        for _ in 0..1 + self.rng.below(5) {
            let text = self.rng.text(120);
            let delta = if thinking {
                ExecutionEvent::ThinkingDelta { text }
            } else {
                ExecutionEvent::TextDelta { text }
            };
            self.put(who, Some(item.clone()), delta);
            match self.rng.below(20) {
                0..8 => self.phase(who, Phase::Thinking, ""),
                8 => {
                    for phase in [Phase::Working, Phase::Thinking].repeat(8) {
                        self.phase(who, phase, "");
                    }
                }
                _ => {}
            }
        }
        if self.chance(30) {
            let text = self.rng.text(120);
            let whole = if thinking {
                ExecutionEvent::ThinkingSnapshot { text }
            } else {
                ExecutionEvent::TextSnapshot { text }
            };
            self.put(who, Some(item.clone()), whole);
        }
        if self.chance(50) {
            self.put(who, None, ExecutionEvent::ContentBoundary);
        }
        who.items.push(item);
    }

    /// A whole message, which a provider may send again.
    fn message(&mut self, who: &mut Speaker) {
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
                path: format!("src/{}.rs", self.rng.below(4)),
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

    /// What a Subagent said before this Thread heard of it.
    fn recall(&mut self, who: &mut Speaker) {
        if let Some(key) = who.key.clone() {
            let id = Some(self.mint("past"));
            let event = ExecutionEvent::Text {
                text: self.rng.text(40),
            };
            self.event(SessionEvent::Activity(ActivityEvent::HistoryContent {
                key,
                id,
                event,
            }));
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
        let output = match self.chance(30) {
            true => {
                let (passed, failed) = (self.rng.below(90), self.rng.below(3));
                format!("test result: {passed} passed; {failed} failed; 0 ignored")
            }
            false => self.rng.text(60),
        };
        let finished = ExecutionEvent::ToolCompleted {
            id,
            output,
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

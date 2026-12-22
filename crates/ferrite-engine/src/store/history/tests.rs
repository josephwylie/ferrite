//! The pages of a log are the log: for any log and any cut of it, the
//! outline and the pages, loaded newest first, show what one replay of the
//! whole log shows, in Blocks, in the Subagents and in state.

use ferrite_core::activity::{
    ActivityEvent, ActivityLimits, AgentInfo, AgentKey, AgentStatus, ExecutionEvent, Subject,
};
use ferrite_core::progress::{Phase, ProgressEvent};
use ferrite_core::provider::Provider;
use ferrite_core::transcript::Compacted;
use ferrite_core::{checkout::WorkspaceBinding, SessionEvent, ThreadId, ToolResult, TurnOutcome};

use super::check::Report;
use super::*;
use crate::store::compat_tests::scratch;
use crate::store::revive_tests::{write_thread, Rng};
use crate::store::{CompletionFacts, Store, ThreadWriter};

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
struct World {
    writer: ThreadWriter,
    rng: Rng,
    minted: u64,
    main: Speaker,
    agents: Vec<Speaker>,
    prompts: Vec<String>,
}

impl World {
    fn write(store: &Store, seed: u64, turns: usize) -> ThreadId {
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
        self.writer.record_prompt(&text).unwrap();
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
        if self.chance(80) {
            let elapsed_ms = self.rng.below(10_000);
            self.writer
                .record_completion(
                    &Subject::Main,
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
            self.event(SessionEvent::Activity(ActivityEvent::Status { key, state }));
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
        match self.rng.below(29) {
            0..=4 => {
                // One item, streamed, sometimes settled by its whole text.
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
                    if self.chance(40) {
                        self.phase(who, Phase::Thinking, "");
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
            5 | 6 => {
                // A whole message, which a provider may send again.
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
            7..=11 => {
                let command = self.rng.text(12);
                self.start(who, "Bash", serde_json::json!({ "command": command }));
            }
            12..=15 => {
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
            16 => {
                if let Some(id) = running {
                    let text = self.rng.text(60);
                    self.put(who, None, ExecutionEvent::ToolOutputDelta { id, text });
                }
            }
            17 => {
                if let Some(id) = self.pick(&who.background) {
                    who.background.retain(|call| *call != id);
                    self.finish(who, id, false);
                }
            }
            18 => {
                let recent = who.items.len().saturating_sub(3);
                if let Some(item) = self.pick(&who.items[recent..]) {
                    self.put(who, None, ExecutionEvent::Retract { ids: vec![item] });
                }
            }
            19 => match self.rng.below(4) {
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
            },
            20 => {
                let replace = self.chance(50);
                let input = serde_json::json!({ "title": "t", "html": "<p>", "replace": replace });
                self.start(who, "mcp__ferrite__show_visual", input);
            }
            21 => {
                let input = serde_json::json!({ "next": ["Commit"] });
                self.start(who, "mcp__ferrite__next_steps", input);
            }
            22 if who.key.is_none() => {
                let ids = [self.pick(&who.settled), self.pick(&who.running)];
                self.event(SessionEvent::ToolSummary {
                    ids: ids.into_iter().flatten().collect(),
                    summary: "did things".into(),
                });
            }
            23 if who.key.is_none() => {
                if self.chance(40) {
                    self.prompt();
                } else if let Some(id) = running {
                    who.running.retain(|call| *call != id);
                    who.settled.push(id.clone());
                    self.event(SessionEvent::ToolDenied { id });
                }
            }
            22 | 23 => {
                let item = self.mint("brief");
                let text = self.rng.text(30);
                self.put(who, Some(item), ExecutionEvent::Prompt { text });
            }
            24 => {
                let outcome = self.outcome();
                if who.key.is_some() {
                    who.running.clear();
                    let ended = ExecutionEvent::TurnEnded {
                        outcome,
                        cost_usd: None,
                    };
                    self.put(who, None, ended);
                } else {
                    self.event(SessionEvent::Activity(ActivityEvent::BackgroundTurnEnded {
                        outcome,
                        cost_usd: None,
                    }));
                }
            }
            25 => {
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
            26 => {
                // A reasoning summary, whose parts stream and settle by number.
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
            27 => {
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
            _ => {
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
        }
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
    let mut pages = 0;
    for (piece, page) in [(1, 1), (300, 1), (300, 2_000), (2_000, 9_000)] {
        let mut report = Report::default();
        read(store, id, Cuts { page, piece })
            .compare(&mut report)
            .unwrap();
        if let Some(first) = report.differences.first() {
            panic!(
                "seed {seed}, pieces of {piece}, pages of {page}: {:?}, the first\n{}",
                report
                    .differences
                    .iter()
                    .map(|it| &it.what)
                    .collect::<Vec<_>>(),
                first.detail
            );
        }
        pages += report.pages;
    }
    pages
}

fn read(store: &Store, id: ThreadId, cuts: Cuts) -> History {
    History::read(id, File::open(store.log_path(id)).unwrap(), cuts).unwrap()
}

fn pages_show_the_whole_log(seeds: std::ops::Range<u64>) {
    let mut pages = 0;
    for seed in seeds {
        let store = Store::open(scratch(&format!("history-{seed}"))).unwrap();
        let id = World::write(&store, seed, 4 + seed as usize % 24);
        pages += check(&store, id, seed);
        if seed % 8 == 0 {
            let id = write_thread(&store, seed, 60);
            pages += check(&store, id, seed);
        }
    }
    assert!(pages > 1000, "the logs were barely cut: {pages} pages");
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

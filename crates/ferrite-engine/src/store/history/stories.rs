//! Threads that live on after they were opened (`lived`), told step by step:
//! what once went wrong.

use std::time::Duration;

use ferrite_core::activity::{ActivityEvent, AgentKey, AgentStatus, ExecutionEvent, Subject};
use ferrite_core::progress::{Phase, ProgressEvent};
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::LogRecord;
use ferrite_core::transcript::{Input, Status};
use ferrite_core::{DecisionDelivery, RunState, SessionControl, SessionEvent, ToolResult, TurnOutcome};

use super::lived::{live, Lived, Step};
use super::window::LINKS;
use crate::store::compat_tests::scratch;
use crate::store::Store;

/// A Thread told step by step.
pub(super) struct Story(Vec<Step>);

impl Story {
    pub(super) fn new() -> Self {
        let store = Store::open(scratch("story")).unwrap();
        let binding = ferrite_core::checkout::WorkspaceBinding::Main {
            checkout: "/fixture/repo".into(),
        };
        let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
        writer.write_fully().unwrap();
        let log = std::fs::read_to_string(store.log_path(id)).unwrap();
        Self(
            log.split_inclusive('\n')
                .map(|line| Step::Line(line.into()))
                .collect(),
        )
    }

    pub(super) fn input(mut self, input: Input) -> Self {
        let line = LogRecord::of(&input, None).expect("a line of a log");
        let line = serde_json::to_string(&line).unwrap() + "\n";
        self.0.push(Step::Line(line));
        self
    }

    /// `call` failed, having run for `took`.
    fn failed(mut self, call: &str, took: Duration) -> Self {
        let ended = Input::Event(SessionEvent::Activity(ActivityEvent::MainContent {
            id: None,
            event: settled(call, true),
        }));
        let line = LogRecord::of(&ended, Some(took)).expect("a line of a log");
        let line = serde_json::to_string(&line).unwrap() + "\n";
        self.0.push(Step::Line(line));
        self
    }

    pub(super) fn main(self, id: Option<&str>, event: ExecutionEvent) -> Self {
        let id = id.map(str::to_owned);
        self.activity(ActivityEvent::MainContent { id, event })
    }

    pub(super) fn agent(self, id: Option<&str>, event: ExecutionEvent) -> Self {
        let id = id.map(str::to_owned);
        let key = named("agent");
        self.activity(ActivityEvent::Content { key, id, event })
    }

    fn activity(self, event: ActivityEvent) -> Self {
        self.input(Input::Event(SessionEvent::Activity(event)))
    }

    pub(super) fn prompt(self, text: &str) -> Self {
        self.input(Input::Prompt(text.into()))
            .input(Input::PromptObservation {
                sent_at: "7:31 pm".into(),
                prompt_id: Some(text.into()),
            })
    }

    pub(super) fn says(self, item: &str) -> Self {
        let text = item.to_owned();
        self.main(Some(item), ExecutionEvent::TextDelta { text })
    }

    pub(super) fn turns(self, count: usize) -> Self {
        (0..count).fold(self, |story, at| {
            story
                .prompt(&format!("ask {at}"))
                .says(&format!("answer {at}"))
        })
    }

    pub(super) fn then(mut self, steps: impl IntoIterator<Item = Step>) -> Self {
        self.0.extend(steps);
        self
    }

    /// It shows at each point what a Thread replayed whole and kept live does.
    #[track_caller]
    pub(super) fn lives(self) {
        self.lived();
    }

    #[track_caller]
    pub(super) fn lived(self) -> Lived {
        match live(&self.0, &LINKS) {
            Ok(lived) => lived,
            Err(differs) => panic!("{}: {}", differs.what, differs.detail),
        }
    }
}

fn named(agent: &str) -> AgentKey {
    AgentKey::new(Provider::Claude, "root", agent)
}

pub(super) fn started(call: &str) -> ExecutionEvent {
    ExecutionEvent::ToolStarted {
        id: call.into(),
        name: "Bash".into(),
        input: serde_json::json!({ "command": "ls" }),
    }
}

fn visual(call: &str, replace: bool) -> ExecutionEvent {
    ExecutionEvent::ToolStarted {
        id: call.into(),
        name: "mcp__ferrite__show_visual".into(),
        input: serde_json::json!({ "title": "t", "html": "<p>", "replace": replace }),
    }
}

pub(super) fn settled(call: &str, is_error: bool) -> ExecutionEvent {
    ExecutionEvent::ToolCompleted {
        id: call.into(),
        output: String::new(),
        is_error,
        result: ToolResult::Opaque,
    }
}

fn phase(phase: Phase) -> ExecutionEvent {
    ExecutionEvent::Progress {
        event: ProgressEvent::Phase {
            phase,
            detail: String::new(),
        },
    }
}

#[test]
fn a_message_that_a_question_parts_keeps_the_names_of_its_rows() {
    let text = "\n\n**bold** turn".to_owned();
    Story::new()
        .prompt("ask")
        .then([Step::Open, Step::Connect])
        .says("part")
        .then([Step::Ask(0, DecisionDelivery::Blocking)])
        .main(Some("part"), ExecutionEvent::TextDelta { text })
        .lives();
}

#[test]
fn rows_loaded_by_scrolling_back_stay_after_the_next_event() {
    Story::new()
        .turns(20)
        .then([Step::Open, Step::Connect])
        .then((0..15).map(|_| Step::Load(0)))
        .says("live")
        .then((0..2).map(|_| Step::Load(0)))
        .lives();
}

#[test]
fn rows_loaded_by_scrolling_back_stay_as_code_gets_its_colours() {
    let text = "```rust\nlet x = 1;\n```\n".to_owned();
    Story::new()
        .prompt("ask for code")
        .main(Some("code"), ExecutionEvent::TextDelta { text })
        .turns(10)
        .then([Step::Open, Step::Connect])
        .then((0..15).map(|_| Step::Load(0)))
        .lives();
}

#[test]
fn a_rewind_to_a_prompt_loaded_by_scrolling_back_leaves_what_came_before_it() {
    let text = "whole".to_owned();
    let prompt = "ask 2".to_owned();
    Story::new()
        .turns(5)
        .then([Step::Open, Step::Connect])
        .then((0..4).map(|_| Step::Load(0)))
        .input(Input::Rewind { prompt, dropped: 3 })
        .prompt("again")
        .says("part")
        .main(Some("part"), ExecutionEvent::TextSnapshot { text })
        .lives();
}

#[test]
fn a_message_that_a_rewind_dropped_unloaded_shows_when_told_again() {
    let text = "told again".to_owned();
    let prompt = "ask 2".to_owned();
    Story::new()
        .turns(5)
        .then([Step::Open, Step::Connect])
        .input(Input::Rewind { prompt, dropped: 3 })
        .prompt("again")
        .main(Some("answer 3"), ExecutionEvent::TextSnapshot { text })
        .lives();
}

#[test]
fn a_visual_replaces_the_same_one_where_an_older_one_still_draws() {
    Story::new()
        .prompt("ask")
        .main(None, visual("still draws", false))
        .main(None, visual("first", false))
        .main(None, settled("first", false))
        .main(None, visual("second", true))
        .main(None, settled("second", false))
        .turns(3)
        .then([Step::Open, Step::Connect])
        .lives();
}

#[test]
fn a_visual_told_twice_how_it_went_replaces_one() {
    let ended = ExecutionEvent::TurnEnded {
        outcome: TurnOutcome::Completed,
        cost_usd: None,
    };
    Story::new()
        .prompt("ask")
        .main(None, visual("first", false))
        .main(None, visual("second", false))
        .main(None, ended)
        .prompt("ask again")
        .main(None, visual("third", true))
        .main(None, settled("third", false))
        .main(None, settled("third", true))
        .turns(1)
        .then([Step::Open, Step::Connect])
        .lives();
}

/// Its row is the live fold's until a shorter newest page lets go of it.
#[test]
fn a_call_that_ends_on_a_page_already_here_stays_ended_as_the_thread_grows() {
    Story::new()
        .prompt("ask")
        .main(None, started("one"))
        .turns(1)
        .then([Step::Open, Step::Connect, Step::Load(0), Step::Look])
        .main(None, settled("one", false))
        .turns(8)
        .lives();
}

#[test]
fn a_failure_after_its_turn_ended_says_how_long_its_call_took() {
    Story::new()
        .prompt("ask")
        .main(None, started("one"))
        .main(None, started("two"))
        .activity(ActivityEvent::BackgroundTurnEnded {
            outcome: TurnOutcome::Interrupted,
            cost_usd: None,
        })
        .failed("one", Duration::from_secs(2))
        .prompt("ask again")
        .then([Step::Open, Step::Connect])
        .lives();
}

/// As a turn that is stopped, or a Session that goes, ends a call.
#[test]
fn a_call_that_ended_with_no_result_keeps_its_time() {
    let stopped = ExecutionEvent::TurnEnded {
        outcome: TurnOutcome::Interrupted,
        cost_usd: None,
    };
    let runs = || {
        let story = Story::new().prompt("ask").then([Step::Open, Step::Connect]);
        let story = story.main(None, started("call"));
        story.agent(None, started("its call")).then([Step::Running])
    };
    runs().main(None, stopped).then([Step::Disconnect]).lives();
    runs().then([Step::Disconnect]).turns(3).lives();
    let closed = SessionEvent::Closed {
        reason: "exited".into(),
    };
    runs().input(Input::Event(closed)).lives();
}

#[test]
fn a_subagents_call_that_a_crash_cut_off_has_ended_when_its_page_loads() {
    Story::new()
        .prompt("ask")
        .agent(Some("call"), started("call"))
        .then([Step::Open, Step::Connect, Step::Load(1)])
        .lives();
}

#[test]
fn a_subagent_goes_on_while_no_page_of_it_is_loaded() {
    let (outcome, cost_usd) = (TurnOutcome::Completed, None);
    Story::new()
        .prompt("ask")
        .agent(
            None,
            ExecutionEvent::Prompt {
                text: "look".into(),
            },
        )
        .then([Step::Open, Step::Connect])
        .agent(
            Some("found"),
            ExecutionEvent::TextDelta {
                text: "found".into(),
            },
        )
        .agent(None, ExecutionEvent::TurnEnded { outcome, cost_usd })
        .lives();
}

#[test]
fn a_message_sent_again_from_a_page_not_loaded_shows_once() {
    let text = ExecutionEvent::Text {
        text: "hello".into(),
    };
    Story::new()
        .prompt("ask")
        .main(Some("hello"), text.clone())
        .prompt("ask more")
        .then([Step::Open, Step::Connect])
        .main(Some("hello"), text)
        .then([Step::Load(0)])
        .lives();
}

#[test]
fn a_message_told_whole_from_a_page_not_loaded_shows_once() {
    let text = "hello, all of it".to_owned();
    Story::new()
        .prompt("ask")
        .says("hello")
        .prompt("ask more")
        .then([Step::Open, Step::Connect])
        .main(Some("hello"), ExecutionEvent::TextSnapshot { text })
        .then([Step::Load(0)])
        .lives();
}

#[test]
fn a_message_taken_back_before_the_thread_opened_stays_gone() {
    let text = "hello".to_owned();
    let ids = vec!["hello".to_owned()];
    Story::new()
        .prompt("ask")
        .says("hello")
        .main(None, ExecutionEvent::Retract { ids })
        .prompt("ask more")
        .then([Step::Open, Step::Connect])
        .main(Some("hello"), ExecutionEvent::TextDelta { text })
        .lives();
}

#[test]
fn a_subagent_nobody_reads_stays_at_rest_as_its_words_are_told_whole() {
    let part = "part".to_owned();
    let whole = "all of it".to_owned();
    Story::new()
        .prompt("ask")
        .agent(Some("words"), ExecutionEvent::TextDelta { text: part })
        .then([Step::Open, Step::Connect])
        .agent(Some("words"), ExecutionEvent::TextSnapshot { text: whole })
        .lives();
}

#[test]
fn a_call_told_to_run_from_a_page_not_loaded_names_no_row() {
    Story::new()
        .prompt("ask")
        .then([Step::Open, Step::Connect])
        .main(None, started("long"))
        .turns(20)
        .then([Step::Look, Step::Running])
        .lives();
}

#[test]
fn a_prompt_after_a_question_was_withdrawn_joins_the_turn_that_runs() {
    Story::new()
        .then([Step::Open, Step::Connect])
        .prompt("ask")
        .then([Step::Ask(0, DecisionDelivery::Blocking), Step::Answer(None)])
        .prompt("more")
        .lives();
}

#[test]
fn a_compaction_that_its_turns_end_settles_is_drawn_settled() {
    Story::new()
        .prompt("ask")
        .then([Step::Open, Step::Connect])
        .main(None, phase(Phase::Compacting))
        .input(Input::CompletionObservation {
            elapsed_ms: 1,
            completed_at: "7:31 pm".into(),
            input_tokens: None,
            output_tokens: None,
            account: None,
        })
        .lives();
}

#[test]
fn a_compaction_that_ended_with_its_session_is_drawn_settled_as_work_goes_on() {
    Story::new()
        .then([Step::Open, Step::Connect])
        .agent(None, phase(Phase::Compacting))
        .then([Step::Load(1), Step::Look, Step::Connect])
        .activity(ActivityEvent::Status {
            key: named("agent"),
            state: AgentStatus::Working,
        })
        .lives();
}

#[test]
fn a_turn_that_a_restart_cut_short_says_so_once_later_words_settle() {
    let thinks = |text: &str| ExecutionEvent::ThinkingDelta { text: text.into() };
    let thought = |text: &str| ExecutionEvent::ThinkingSnapshot { text: text.into() };
    let lived = Story::new()
        .then([Step::Open, Step::Connect])
        .main(Some("first"), thinks("some"))
        .then([Step::Connect])
        .main(Some("first"), thinks("more"))
        .main(Some("first"), thought("whole"))
        .then([Step::Hear(Input::Revived)])
        .main(Some("second"), thinks("some"))
        .main(Some("second"), thought("whole"))
        .lived();
    let cut_short = |row: &&String| row.starts_with("TurnEnd(");
    let rows = &lived.rows;
    assert_eq!(rows.iter().filter(cut_short).count(), 1, "{rows:#?}");
}

#[test]
fn a_refused_permission_mode_is_said_once_and_kept() {
    let refused = || {
        Step::Hear(Input::Event(SessionEvent::ControlRefused {
            control: SessionControl::SetPermissionMode {
                mode: "plan".into(),
            },
            message: "Plan mode is off".into(),
        }))
    };
    let lived = Story::new()
        .prompt("ask")
        .then([Step::Open, Step::Connect, refused(), refused()])
        .says("done")
        .then([refused(), Step::Look])
        .lived();
    let notices = lived.rows.iter().filter(|row| row.contains("Plan mode is off"));
    assert_eq!(notices.count(), 2, "{:?}", lived.rows);
}

#[test]
fn a_turn_whose_question_is_withdrawn_runs_on() {
    let waits = || {
        Step::Hear(Input::Event(SessionEvent::RunState {
            state: RunState::RequiresAction,
        }))
    };
    let ask = || Step::Ask(0, DecisionDelivery::Blocking);
    for asked in [[ask(), waits()], [waits(), ask()]] {
        let lived = Story::new()
            .prompt("ask")
            .then([Step::Open, Step::Connect])
            .then(asked)
            .then([Step::Look, Step::Answer(None), Step::Look])
            .lived();
        assert_eq!(lived.status, Status::Streaming);
    }
}

#[test]
fn a_subagent_told_twice_to_have_stopped_stops_once_though_it_asks_between() {
    let stopped = || ActivityEvent::Status {
        key: named("agent"),
        state: AgentStatus::Interrupted,
    };
    Story::new()
        .prompt("ask")
        .then([Step::Open, Step::Connect])
        .agent(None, started("call"))
        .activity(stopped())
        .then([Step::Ask(1, DecisionDelivery::Blocking)])
        .activity(stopped())
        .lives();
}

#[test]
fn a_call_still_being_written_stays_in_sight_as_its_page_grows_long() {
    let draft = Input::Event(SessionEvent::ToolDraft {
        id: "page".into(),
        name: "mcp__ferrite__show_visual".into(),
        input: serde_json::json!({ "title": "t", "html": "<p>" }),
    });
    Story::new()
        .prompt("ask")
        .then([Step::Open, Step::Connect, Step::Hear(draft)])
        .turns(20)
        .then([Step::Look])
        .lives();
}

#[test]
fn a_turn_that_compacts_twice_settles_the_second_from_a_page_not_loaded() {
    Story::new()
        .prompt("ask")
        .main(None, phase(Phase::Compacting))
        .main(None, phase(Phase::Working))
        .main(None, started("between"))
        .main(None, phase(Phase::Compacting))
        .main(None, started("after"))
        .then([Step::Open, Step::Load(0), Step::Load(0)])
        .main(None, phase(Phase::Working))
        .lives();
}

#[test]
fn what_a_subagent_nobody_reads_takes_back_is_not_its_last_words() {
    let text = "found".to_owned();
    let ids = vec!["found".to_owned()];
    Story::new()
        .prompt("ask")
        .agent(Some("found"), ExecutionEvent::TextDelta { text })
        .agent(None, ExecutionEvent::ContentBoundary)
        .then([Step::Open, Step::Connect])
        .agent(None, ExecutionEvent::Retract { ids })
        .lives();
}

#[test]
fn a_subagent_cut_short_is_told_how_long_it_took_while_nobody_reads_it() {
    let stopped = ExecutionEvent::TurnEnded {
        outcome: TurnOutcome::Interrupted,
        cost_usd: None,
    };
    Story::new()
        .prompt("ask")
        .agent(None, started("call"))
        .agent(None, stopped)
        .then([Step::Open, Step::Connect])
        .activity(ActivityEvent::CompletionObservation {
            subject: Subject::Subagent(named("agent")),
            elapsed_ms: 9_000,
            completed_at: "7:41 pm".into(),
            input_tokens: None,
            output_tokens: None,
        })
        .lives();
}

#[test]
fn a_subagent_known_by_two_names_keeps_the_last_words_of_both() {
    let text = "found".to_owned();
    Story::new()
        .prompt("ask")
        .agent(Some("found"), ExecutionEvent::TextDelta { text })
        .agent(None, ExecutionEvent::ContentBoundary)
        .activity(ActivityEvent::Content {
            key: named("same"),
            id: None,
            event: phase(Phase::Working),
        })
        .then([Step::Open, Step::Connect])
        .activity(ActivityEvent::Alias {
            from: named("agent"),
            to: named("same"),
        })
        .lives();
}

/// Its rows are not here, and what they say changed.
#[test]
fn a_call_of_a_subagent_nobody_reads_that_fails_is_known_to_have_failed() {
    let tests = ExecutionEvent::ToolStarted {
        id: "tests".into(),
        name: "Bash".into(),
        input: serde_json::json!({ "command": "cargo test" }),
    };
    Story::new()
        .prompt("ask")
        .agent(None, tests)
        .agent(None, settled("tests", false))
        .then([Step::Open, Step::Connect])
        .agent(None, settled("tests", true))
        .lives();
}

#[test]
fn a_message_told_whole_that_goes_on_from_a_page_not_loaded_keeps_its_last_words() {
    let says = |text: &str| ExecutionEvent::TextDelta { text: text.into() };
    let whole = ExecutionEvent::TextSnapshot {
        text: "found it".into(),
    };
    Story::new()
        .then([Step::Open, Step::Connect])
        .agent(Some("found"), says("found"))
        .then([Step::Ask(1, DecisionDelivery::Async), Step::Attach(1)])
        .agent(None, phase(Phase::Thinking))
        .agent(Some("found"), says(" more"))
        .agent(Some("found"), whole)
        .lives();
}

#[test]
fn a_rewind_to_a_prompt_no_line_names_leaves_nothing() {
    let ended = ExecutionEvent::TurnEnded {
        outcome: TurnOutcome::Interrupted,
        cost_usd: None,
    };
    let rewind = Input::Rewind {
        prompt: "unknown".into(),
        dropped: 1,
    };
    Story::new()
        .turns(3)
        .main(None, ended)
        .then([Step::Open, Step::Connect])
        .input(rewind.clone())
        .input(rewind)
        .lives();
}

/// The box stands under its answer, and is placed as its turn is cut off.
#[test]
fn a_subagent_that_offers_next_steps_keeps_its_last_words() {
    let offers = ExecutionEvent::ToolStarted {
        id: "offers".into(),
        name: "mcp__ferrite__next_steps".into(),
        input: serde_json::json!({ "next": ["Commit"] }),
    };
    Story::new()
        .prompt("ask")
        .agent(None, offers)
        .agent(Some("found"), ExecutionEvent::TextDelta { text: "found".into() })
        .then([Step::Open, Step::Connect])
        .lives();
}

#[test]
fn a_thread_whose_first_words_are_a_notice_has_a_live_transcript() {
    Story::new()
        .then([Step::Open, Step::Hear(Input::Notice("Ferrite says".into()))])
        .then([Step::Attach(3)])
        .lives();
}

#[test]
fn a_message_after_what_is_told_of_before_starts_its_own_paragraph() {
    let says = |text: &str| ExecutionEvent::TextDelta { text: text.into() };
    let whole = ExecutionEvent::TextSnapshot {
        text: "\nand this".into(),
    };
    Story::new()
        .then([Step::Open, Step::Connect])
        .agent(Some("found"), says("found"))
        .agent(None, started("call"))
        .activity(ActivityEvent::HistoryContent {
            key: named("agent"),
            id: Some("before".into()),
            event: ExecutionEvent::Text { text: "was".into() },
        })
        .agent(Some("next"), whole)
        .agent(None, started("next call"))
        .lives();
}

#[test]
fn next_steps_a_prompt_answered_stay_as_words_before_them_settle() {
    let offers = ExecutionEvent::ToolStarted {
        id: "offers".into(),
        name: "mcp__ferrite__next_steps".into(),
        input: serde_json::json!({ "next": ["Commit"] }),
    };
    let thought = ExecutionEvent::ThinkingSnapshot { text: "a thought".into() };
    let failed = Input::Event(SessionEvent::TurnEnded {
        outcome: TurnOutcome::Error("failed".into()),
        cost_usd: None,
    });
    Story::new()
        .main(Some("thought"), thought)
        .main(None, ExecutionEvent::Retract { ids: vec!["thought".into()] })
        .main(None, offers)
        .prompt("ask")
        .input(failed)
        .says("answer")
        .main(Some("answer"), ExecutionEvent::TextSnapshot { text: "the answer".into() })
        .main(None, started("call"))
        .then([Step::Open])
        .lives();
}

#[test]
fn a_wait_told_again_is_no_second_row() {
    let waits = || {
        ExecutionEvent::Progress {
            event: ProgressEvent::Phase {
                phase: Phase::Waiting,
                detail: "a limit".into(),
            },
        }
    };
    let lived = Story::new()
        .then([Step::Open, Step::Connect])
        .turns(8)
        .main(None, waits())
        .main(None, waits())
        .lived();
    let told = lived.rows.iter().filter(|row| row.contains("a limit"));
    assert_eq!(told.count(), 1, "{:?}", lived.rows);
}

#[test]
fn each_of_two_names_stops_as_often_as_it_worked_once_they_are_one() {
    let of = |name: &str, now| ActivityEvent::Content {
        key: named(name),
        id: None,
        event: phase(now),
    };
    let stopped = || ActivityEvent::Status {
        key: named("agent"),
        state: AgentStatus::Interrupted,
    };
    Story::new()
        .agent(None, started("call"))
        .activity(stopped())
        .activity(of("same", Phase::Thinking))
        .activity(of("agent", Phase::Working))
        .activity(of("same", Phase::Thinking))
        .activity(stopped())
        .activity(ActivityEvent::Alias {
            from: named("same"),
            to: named("agent"),
        })
        .then([Step::Open])
        .lives();
}

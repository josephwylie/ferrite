//! Threads whose window is apart from them (`window`), told step by step:
//! what goes wrong only when an answer comes late, a window opens on a
//! Thread that runs, or its Thread changes hands.

use ferrite_core::activity::ExecutionEvent;
use ferrite_core::transcript::Input;
use ferrite_core::{DecisionDelivery, SessionEvent};

use super::lived::Step;
use super::stories::{settled, started, Story};

fn says(text: &str) -> ExecutionEvent {
    ExecutionEvent::TextDelta { text: text.into() }
}

fn opened() -> Story {
    Story::new().prompt("ask").then([Step::Open, Step::Connect])
}

/// Both halves of the windows open anew.
fn attach() -> [Step; 3] {
    [Step::Attach(0), Step::Attach(1), Step::Look]
}

#[test]
fn a_question_that_waits_as_a_window_opens_is_asked_once() {
    let lived = opened()
        .then([Step::Ask(0, DecisionDelivery::Async)])
        .says("goes on")
        .then(attach())
        .lived();
    let asked = lived.rows.iter().filter(|row| row.contains("May it?"));
    assert_eq!(asked.count(), 1, "{:?}", lived.rows);
}

#[test]
fn a_question_can_be_answered_from_a_window_that_opened_as_it_waited() {
    let ask = || Step::Ask(0, DecisionDelivery::Blocking);
    opened()
        .then([ask(), Step::Answer(Some(true)), ask(), Step::Refuse])
        .then(attach())
        .then([Step::Answer(Some(true)), Step::Look])
        .lives();
}

#[test]
fn a_window_opens_on_all_that_runs() {
    let draft = SessionEvent::ToolDraft {
        id: "page".into(),
        name: "mcp__ferrite__show_visual".into(),
        input: serde_json::json!({ "title": "t" }),
    };
    opened()
        .main(None, started("call"))
        .agent(None, started("its call"))
        .says("words")
        .then([Step::Running, Step::Hear(Input::Event(draft))])
        .then(attach())
        .main(None, settled("call", false))
        .agent(None, settled("its call", false))
        .agent(Some("after"), says("and more"))
        .lives();
}

#[test]
fn an_answer_to_the_window_before_is_no_answer_to_this_one() {
    let story = opened().agent(Some("words"), says("one"));
    let story = story.then([Step::Load(1), Step::Attach(0), Step::Attach(1), Step::Load(0)]);
    (0..12)
        .fold(story, |story, _| story.says("live"))
        .lives();
}

#[test]
fn a_subagent_shown_while_it_streams_shows_on_the_first_answer() {
    let story = opened().agent(Some("words"), says("one"));
    let story = story.then([Step::Load(1)]);
    (0..40)
        .fold(story, |story, _| story.agent(Some("words"), says(" more")))
        .lives();
}

#[test]
fn a_thread_goes_on_with_another_provider_in_sight() {
    opened()
        .turns(2)
        .then([Step::HandOver, Step::Look])
        .turns(1)
        .lives();
}

#[test]
fn a_prompt_taken_unheard_leaves_a_thread_at_rest_as_its_page_is_read_again() {
    let turns = |story: Story| {
        story.turns(8).input(Input::Event(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        }))
    };
    turns(opened())
        .then([Step::Unheard("queued".into()), Step::Look])
        .then(attach())
        .lives();
}

#[test]
fn a_window_goes_on_as_its_server_is_replaced() {
    opened()
        .main(None, started("call"))
        .then([Step::Ask(0, DecisionDelivery::Blocking), Step::HandOff, Step::Look])
        .then([Step::Answer(Some(true))])
        .main(None, settled("call", false))
        .turns(3)
        .lives();
}

#[test]
fn lines_the_disk_did_not_take_show_and_are_paged_once_it_does() {
    opened()
        .turns(2)
        .then([Step::Stick(true)])
        .turns(6)
        .then([Step::Load(0), Step::Attach(0)])
        .turns(1)
        .then([Step::Stick(false)])
        .turns(1)
        .lives();
}

#[test]
fn a_thought_that_a_crash_left_open_is_not_gone_on_with_by_the_next() {
    let summary = ExecutionEvent::ReasoningSummaryDelta {
        text: "**One** thought".into(),
        summary_index: 0,
    };
    let next = ExecutionEvent::ThinkingDelta {
        text: "another".into(),
    };
    opened()
        .agent(Some("summary"), summary)
        .then([Step::Connect])
        .then(attach())
        .agent(Some("item"), next)
        .lives();
}

#[test]
fn a_prompt_rewound_to_twice_takes_all_there_is() {
    let rewind = |to: &str| Input::Rewind {
        prompt: to.into(),
        dropped: 1,
    };
    Story::new()
        .says("text")
        .main(None, started("call"))
        .then([Step::Open])
        .prompt("one")
        .prompt("two")
        .input(rewind("one"))
        .input(rewind("two"))
        .lives();
}

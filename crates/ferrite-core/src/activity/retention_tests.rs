//! Trimming retained history at its limits evicts the oldest Blocks in
//! place. Whatever the stream and the limits, what remains must read as a
//! rebuild from the retained records reads: the same Blocks, in the same
//! Markdown runs, streaming on the same way.
//!
//! The streams leave out what a rebuild itself cannot reproduce from the
//! records, so no eviction could match it: the phases that leave a notice
//! (whether one does depends on the phase before it, which a rebuild keeps
//! from the live view), and a revival's notice, which is not a record.

use super::*;
use crate::transcript::{Block, Body, ToolState};
use crate::FileEdit;

/// Deterministic xorshift, so a failing seed replays exactly. It also
/// keeps the calls in flight as a provider makes them: each call has its
/// own id, its start may be repeated by the snapshot that follows it, it
/// streams output and edits while it runs, and it settles once.
struct Rng(u64, u64, Vec<String>, Option<String>);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len() as u64) as usize]
    }
}

/// Prose in the pieces a provider streams it in: words, paragraph and
/// line breaks, fences, bullets and headings, split anywhere.
fn prose(rng: &mut Rng) -> String {
    const PIECES: &[&str] = &[
        "word ",
        "more words ",
        "a sentence. ",
        "\n\n",
        "\n",
        "```rust\n",
        "fn x() {}\n",
        "```\n",
        "- bullet\n",
        "# Heading\n",
        "**bold** ",
        "`code` ",
        "界",
        "par",
        "tial",
    ];
    (0..1 + rng.below(6)).map(|_| rng.pick(PIECES)).collect()
}

/// A new call; now and then its snapshot will repeat the start next.
fn start(rng: &mut Rng) -> String {
    rng.1 += 1;
    let id = format!("call-{}", rng.1);
    rng.2.push(id.clone());
    if rng.chance(20) {
        rng.3 = Some(id.clone());
    }
    id
}

/// A running call, for its output or edits; a fresh one if none runs.
fn call(rng: &mut Rng) -> String {
    if rng.2.is_empty() {
        return start(rng);
    }
    let at = rng.below(rng.2.len() as u64) as usize;
    rng.2[at].clone()
}

/// A running call settling, never to be heard from again.
fn settle(rng: &mut Rng) -> String {
    let id = call(rng);
    rng.2.retain(|open| *open != id);
    id
}

fn main_input(rng: &mut Rng) -> Input {
    if let Some(id) = rng.3.take() {
        return Input::Event(SessionEvent::ToolStarted {
            id,
            name: "Bash".into(),
            input: serde_json::json!({ "command": "cargo test", "file_path": "src/a.rs" }),
        });
    }
    match rng.below(20) {
        0..=4 => Input::Event(SessionEvent::TextDelta { text: prose(rng) }),
        5 => Input::Event(SessionEvent::ThinkingDelta {
            text: if rng.chance(10) {
                String::new()
            } else {
                prose(rng)
            },
        }),
        6 => Input::Event(SessionEvent::ReasoningSummaryDelta {
            text: prose(rng),
            summary_index: rng.below(3),
        }),
        7 => Input::Event(SessionEvent::ReasoningSummaryPart {
            item_id: format!("item-{}", rng.below(3)),
            summary_index: rng.below(2),
            text: prose(rng),
            snapshot: rng.chance(30),
        }),
        8 => Input::Event(SessionEvent::ToolStarted {
            id: start(rng),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "cargo test", "file_path": "src/a.rs" }),
        }),
        9 => Input::Event(SessionEvent::ToolOutputDelta {
            id: call(rng),
            text: prose(rng),
        }),
        10 => Input::Event(SessionEvent::ToolCompleted {
            id: settle(rng),
            output: prose(rng),
            is_error: rng.chance(20),
            result: ToolResult::Opaque,
        }),
        11 => Input::Event(SessionEvent::FileChanges {
            id: call(rng),
            edits: vec![FileEdit {
                path: "src/a.rs".into(),
                hunks: Vec::new(),
            }],
        }),
        12 => Input::Event(SessionEvent::TurnEnded {
            // The turn's end retires whatever still runs.
            outcome: {
                rng.2.clear();
                match rng.below(3) {
                    0 => TurnOutcome::Completed,
                    1 => TurnOutcome::Interrupted,
                    _ => TurnOutcome::Error("failed".into()),
                }
            },
            cost_usd: None,
        }),
        13 => Input::CompletionObservation {
            elapsed_ms: rng.below(10_000),
            completed_at: "7:31 pm".into(),
            input_tokens: Some(rng.below(1000)),
            output_tokens: None,
            account: None,
        },
        14 => {
            if rng.chance(50) {
                Input::Prompt(prose(rng))
            } else {
                Input::PromptObservation {
                    sent_at: format!("7:{:02} pm", rng.below(60)),
                    prompt_id: None,
                }
            }
        }
        15 => match rng.below(3) {
            0 => Input::Notice(prose(rng)),
            1 => Input::Answered {
                allowed: rng.chance(50),
                tool_name: "Bash".into(),
            },
            _ => Input::Event(SessionEvent::ContentBoundary),
        },
        18 | 19 => Input::Event(SessionEvent::Progress {
            event: crate::progress::ProgressEvent::Phase {
                phase: match rng.below(3) {
                    0 => crate::progress::Phase::Thinking,
                    1 => crate::progress::Phase::Answering,
                    _ => crate::progress::Phase::Working,
                },
                detail: String::new(),
            },
        }),
        _ => Input::Event(SessionEvent::TokenUsage {
            total_tokens: rng.below(1000),
            input_tokens: rng.below(1000),
            cached_input_tokens: 0,
            output_tokens: rng.below(1000),
            reasoning_output_tokens: 0,
            context_window: None,
        }),
    }
}

/// A child's content: identified deliveries that stream, complete,
/// snapshot and retract — the record shapes Main's own events never take.
fn child_event(rng: &mut Rng) -> (Option<String>, ExecutionEvent) {
    let id = Some(format!("item-{}", rng.below(4)));
    let event = match rng.below(10) {
        0..=2 => ExecutionEvent::TextDelta { text: prose(rng) },
        8 => ExecutionEvent::ReasoningSummaryDelta {
            text: prose(rng),
            summary_index: rng.below(2),
        },
        9 => ExecutionEvent::Progress {
            event: crate::progress::ProgressEvent::Phase {
                phase: crate::progress::Phase::Thinking,
                detail: String::new(),
            },
        },
        3 => ExecutionEvent::Text { text: prose(rng) },
        4 => ExecutionEvent::TextSnapshot { text: prose(rng) },
        5 => ExecutionEvent::ThinkingSnapshot { text: prose(rng) },
        6 => ExecutionEvent::ToolStarted {
            id: {
                // Only Main's own stream repeats a start here.
                let id = start(rng);
                rng.3 = None;
                id
            },
            name: "Bash".into(),
            input: serde_json::Value::Null,
        },
        _ => {
            if rng.chance(15) {
                ExecutionEvent::Retract {
                    ids: vec![format!("item-{}", rng.below(4))],
                }
            } else {
                ExecutionEvent::ToolCompleted {
                    id: settle(rng),
                    output: prose(rng),
                    is_error: false,
                    result: ToolResult::Opaque,
                }
            }
        }
    };
    (id, event)
}

/// A Block as a reader sees it, with each Markdown run named by the index
/// of its first member: ids are minted afresh by a rebuild, runs are not
/// an identity a reader can see, only which sections join.
type Shape = (Body, Option<String>, Option<String>, Option<usize>);

fn shape(blocks: &[Block]) -> Vec<Shape> {
    blocks
        .iter()
        .map(|block| {
            let run = block.markdown_run.map(|run| {
                blocks
                    .iter()
                    .position(|other| other.markdown_run == Some(run))
                    .expect("its own run")
            });
            (
                block.body.clone(),
                block.markdown.clone(),
                block.sent_at.clone(),
                run,
            )
        })
        .collect()
}

/// What a rebuild would show: every retained record replayed into a fresh
/// Transcript, the live runtime restored over it.
fn rebuilt(state: &SubjectState, limits: ActivityLimits) -> Transcript {
    let mut transcript =
        Transcript::with_capacity(Arc::new(Lexer::new().0), limits.blocks_per_subject);
    for record in &state.records {
        transcript.apply(record.input.clone());
    }
    transcript.restore_runtime(state.transcript.runtime());
    transcript
}

fn check(state: &SubjectState, limits: ActivityLimits, seed: u64, step: usize, subject: &str) {
    let rebuilt = rebuilt(state, limits);
    assert_eq!(
        shape(state.transcript.blocks()),
        shape(rebuilt.blocks()),
        "{subject} diverged from its rebuild: seed {seed}, step {step}"
    );
}

#[test]
fn trimmed_history_reads_as_a_rebuild_from_the_retained_records() {
    trimmed_histories_read_as_rebuilds(20);
}

/// Earlier history is said to be gone once a row of it is, and not when the
/// records that fell away drew none.
#[test]
fn records_that_drew_no_row_fall_away_unsaid() {
    let mut activity = Activity::new(ActivityLimits {
        content_bytes_per_subject: 300,
        ..ActivityLimits::default()
    });
    let said = |activity: &Activity| {
        let main = &activity.main;
        let partial = main.coverage() == TranscriptCoverage::Partial;
        (partial, main.transcript.earlier_dropped())
    };
    let words = |id: &str, event| {
        let id = Some(id.into());
        let said = SessionEvent::Activity(ActivityEvent::MainContent { id, event });
        ActivityInput::Replay(Input::Event(said))
    };
    for plan in 0..10 {
        let label = crate::account::AccountLabel {
            plan: Some(format!("plan {plan}")),
            ..Default::default()
        };
        let label = SessionEvent::AccountLabel(label);
        activity.apply(ActivityInput::Replay(Input::Event(label)));
    }
    assert!(activity.main.records.len() < 10, "the limit was reached");
    let snapshot = |text: String| words("first", ExecutionEvent::TextSnapshot { text });
    activity.apply(words("first", ExecutionEvent::TextDelta { text: "a".into() }));
    activity.apply(snapshot("b".into()));
    assert_eq!(said(&activity), (false, false));

    activity.apply(words("second", ExecutionEvent::TextDelta { text: "c".into() }));
    activity.apply(snapshot("d".repeat(300)));
    assert_eq!(said(&activity), (true, true));
}

/// The same property over five times the seeds, for rarer interleavings.
#[test]
#[ignore = "soak: the full seed sweep"]
fn trimmed_history_reads_as_a_rebuild_across_many_seeds() {
    trimmed_histories_read_as_rebuilds(100);
}

fn trimmed_histories_read_as_rebuilds(seeds: u64) {
    let mut in_place = 0;
    let mut rebuilds = 0;
    for seed in 1..=seeds {
        let mut rng = Rng(
            seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            0,
            Vec::new(),
            None,
        );
        let limits = ActivityLimits {
            blocks_per_subject: 1 + rng.below(40) as usize,
            content_bytes_per_subject: 40 + rng.below(3000) as usize,
            ..ActivityLimits::default()
        };
        let mut activity = Activity::new(limits);
        activity.apply(ActivityInput::Connect { generation: 1 });
        let key = AgentKey::new(Provider::Codex, "root", "child");
        let mut info = AgentInfo::new(key.clone());
        info.parent = Some(Subject::Main);
        activity.apply(ActivityInput::Observe {
            generation: 1,
            event: ActivityEvent::Discovered(info),
            at: crate::clock::instant(),
        });
        for step in 0..240 {
            let at = crate::clock::instant();
            let main = rng.3.is_some() || rng.chance(80);
            let generation = if main {
                activity.main.revision
            } else {
                activity.agents[&key].state.revision
            };
            let update = if main {
                activity.apply(ActivityInput::Main {
                    input: main_input(&mut rng),
                    at,
                })
            } else {
                let (id, event) = child_event(&mut rng);
                activity.apply(ActivityInput::Observe {
                    generation: 1,
                    event: ActivityEvent::Content {
                        key: key.clone(),
                        id,
                        event,
                    },
                    at,
                })
            };
            let state = if main {
                &activity.main
            } else {
                &activity.agents[&key].state
            };
            if state.revision != generation {
                rebuilds += 1;
            } else if update
                .blocks
                .iter()
                .any(|(_, blocks)| !blocks.evicted.is_empty())
            {
                in_place += 1;
            }
            check(&activity.main, limits, seed, step, "Main");
            check(&activity.agents[&key].state, limits, seed, step, "child");
        }
    }
    assert!(
        in_place > rebuilds,
        "trimming should mostly evict in place: {in_place} in place, {rebuilds} rebuilt"
    );
}

/// A steer joined a turn whose own prompt then fell away. Redrawn from what
/// is left, it still does not begin a turn, and nor does the next.
#[test]
fn a_steer_outlives_the_prompt_of_the_turn_it_joined() {
    let mut activity = Activity::new(ActivityLimits {
        content_bytes_per_subject: 300,
        ..ActivityLimits::default()
    });
    let prompt = |text: &str| ActivityInput::Replay(Input::Prompt(text.into()));
    let words = |event| {
        let id = Some("words".into());
        let said = SessionEvent::Activity(ActivityEvent::MainContent { id, event });
        ActivityInput::Replay(Input::Event(said))
    };
    let snapshot = |text: String| words(ExecutionEvent::TextSnapshot { text });
    let prompts = |activity: &Activity| -> Vec<_> {
        let blocks = activity.main.transcript.blocks().iter();
        let prompts = blocks.filter_map(|block| match &block.body {
            Body::Prompt(text) => Some((text.clone(), block.steer)),
            _ => None,
        });
        prompts.collect()
    };
    activity.apply(prompt(&"a".repeat(200)));
    activity.apply(prompt("and"));
    let text = "b".repeat(150);
    activity.apply(words(ExecutionEvent::TextDelta { text }));
    assert_eq!(prompts(&activity), [("and".into(), true)]);
    activity.apply(snapshot("c".repeat(150)));
    assert_eq!(prompts(&activity), [("and".into(), true)]);

    activity.apply(snapshot("d".repeat(299)));
    assert!(prompts(&activity).is_empty());
    activity.apply(prompt("!"));
    assert_eq!(prompts(&activity), [("!".into(), true)]);
}

/// History content starts no turn, in a rebuild either: the prompt after it
/// is no steer, and drops the next steps offered before it.
#[test]
fn a_rebuild_starts_no_turn_with_history_content() {
    let key = AgentKey::new(Provider::Claude, "root", "a");
    let say = |id: &str, event| ActivityEvent::Content {
        key: key.clone(),
        id: Some(id.into()),
        event,
    };
    let text = |text: &str| text.to_owned();
    let mut activity = Activity::default();
    activity.apply(ActivityInput::Connect { generation: 1 });
    for event in [
        ActivityEvent::HistoryContent {
            key: key.clone(),
            id: Some("past".into()),
            event: ExecutionEvent::Text { text: text("before") },
        },
        say(
            "steps",
            ExecutionEvent::ToolStarted {
                id: "steps".into(),
                name: "mcp__ferrite__next_steps".into(),
                input: serde_json::json!({"next": ["Commit"]}),
            },
        ),
        say("brief", ExecutionEvent::Prompt { text: text("go") }),
        say("words", ExecutionEvent::TextDelta { text: text("a") }),
        // Rebuilds.
        say("words", ExecutionEvent::TextSnapshot { text: text("b") }),
        say(
            "end",
            ExecutionEvent::TurnEnded {
                outcome: TurnOutcome::Completed,
                cost_usd: None,
            },
        ),
    ] {
        let update = activity.apply(ActivityInput::Observe {
            generation: 1,
            event: event.clone(),
            at: Instant::now(),
        });
        assert!(!update.rejected, "{event:?}");
    }
    let subject = activity.view().subject(&Subject::Subagent(key)).unwrap();
    let mut blocks = subject.transcript().blocks().iter();
    assert!(!blocks.any(|block| matches!(block.body, Body::NextSteps(_))));
}

/// A Subagent is gone in the middle of a turn, and another name joins it. The
/// next prompt begins a turn, in a rebuild as it did live.
#[test]
fn a_rebuild_leaves_joined_names_as_the_join_did() {
    let [a, b] = ["a", "b"].map(|id| AgentKey::new(Provider::Claude, "root", id));
    let say = |key: &AgentKey, id: &str, event| ActivityEvent::Content {
        key: key.clone(),
        id: Some(id.into()),
        event,
    };
    let text = |text: &str| text.to_owned();
    let mut activity = Activity::default();
    activity.apply(ActivityInput::Connect { generation: 1 });
    let mut rows = |event: ActivityEvent| -> Vec<_> {
        let update = activity.apply(ActivityInput::Observe {
            generation: 1,
            event: event.clone(),
            at: Instant::now(),
        });
        assert!(!update.rejected, "{event:?}");
        let subject = activity.view().subject(&Subject::Subagent(a.clone())).unwrap();
        let blocks = subject.transcript().blocks().iter();
        blocks.map(|block| (block.body.clone(), block.steer)).collect()
    };
    rows(say(&a, "of a", ExecutionEvent::TextDelta { text: text("a") }));
    rows(say(&b, "of b", ExecutionEvent::TextDelta { text: text("b") }));
    rows(ActivityEvent::Status {
        key: a.clone(),
        state: AgentStatus::NotFound,
    });
    let steps = ExecutionEvent::ToolStarted {
        id: "steps".into(),
        name: "mcp__ferrite__next_steps".into(),
        input: serde_json::json!({"next": ["Commit"]}),
    };
    rows(say(&a, "steps", steps));
    rows(ActivityEvent::Alias {
        from: b.clone(),
        to: a.clone(),
    });
    rows(say(&a, "go", ExecutionEvent::Prompt { text: text("go") }));
    let ended = ExecutionEvent::TurnEnded {
        outcome: TurnOutcome::Completed,
        cost_usd: None,
    };
    rows(say(&a, "end", ended));
    let mut live = rows(say(&a, "words", ExecutionEvent::TextDelta { text: text("c") }));
    let mut rebuilt = rows(say(&a, "words", ExecutionEvent::TextSnapshot { text: text("d") }));
    // The words themselves are what the snapshot says anew.
    live.pop();
    rebuilt.pop();
    assert_eq!(rebuilt, live);
    assert!(live.contains(&(Body::Prompt(text("go")), false)));
}

/// Two names join before either says a thing. It changes nothing of how what
/// they say later reads beside a third name's.
#[test]
fn a_join_of_silent_names_says_nothing_of_a_third() {
    let [a, b, c] = ["a", "b", "c"].map(|id| AgentKey::new(Provider::Claude, "root", id));
    let prompt = |key: &AgentKey, text: &str| ActivityEvent::Content {
        key: key.clone(),
        id: Some(text.into()),
        event: ExecutionEvent::Prompt { text: text.into() },
    };
    let alias = |from: &AgentKey, to: &AgentKey| ActivityEvent::Alias {
        from: from.clone(),
        to: to.clone(),
    };
    let steers = |silent: Vec<ActivityEvent>| -> Vec<_> {
        let mut activity = Activity::default();
        activity.apply(ActivityInput::Connect { generation: 1 });
        let said = [prompt(&a, "one")]
            .into_iter()
            .chain(silent)
            .chain([prompt(&b, "two"), alias(&b, &a)]);
        for event in said {
            activity.apply(ActivityInput::Observe {
                generation: 1,
                event,
                at: Instant::now(),
            });
        }
        let subject = activity.view().subject(&Subject::Subagent(a.clone())).unwrap();
        let blocks = subject.transcript().blocks().iter();
        blocks.map(|block| block.steer).collect()
    };
    let joined = vec![introduced(&b), introduced(&c), alias(&c, &b)];
    assert_eq!(steers(joined), steers(vec![introduced(&b)]));
}

/// A Subagent that fails, says more and fails again ended two turns. Told
/// twice of one failure, it ended one.
#[test]
fn each_turn_a_subagent_fails_ends_with_a_row_live_replayed_and_rebuilt() {
    use crate::thread_log::LogRecord;
    let key = AgentKey::new(Provider::Claude, "root", "a");
    let say = |id: &str, event| ActivityEvent::Content {
        key: key.clone(),
        id: Some(id.into()),
        event,
    };
    let text = |text: &str| text.to_owned();
    let failed = ActivityEvent::Status {
        key: key.clone(),
        state: AgentStatus::Failed,
    };
    let (mut live, mut replayed) = (Activity::default(), Activity::default());
    live.apply(ActivityInput::Connect { generation: 1 });
    let mut hear = |event: ActivityEvent| {
        live.apply(ActivityInput::Observe {
            generation: 1,
            event: event.clone(),
            at: Instant::now(),
        });
        let line = LogRecord::of(&Input::Event(SessionEvent::Activity(event)), None);
        replayed.apply(ActivityInput::Replay(line.unwrap().input().unwrap()));
        [&live, &replayed].map(|activity| -> Vec<_> {
            let view = activity.view();
            let subject = view.subject(&Subject::Subagent(key.clone())).unwrap();
            let blocks = subject.transcript().blocks().iter();
            blocks
                .map(|block| matches!(block.body, Body::TurnEnd(_)))
                .collect()
        })
    };
    hear(say("one", ExecutionEvent::TextDelta { text: text("a") }));
    hear(failed.clone());
    assert_eq!(hear(failed.clone()), [[false, true], [false, true]]);
    hear(say("two", ExecutionEvent::TextDelta { text: text("b") }));
    let twice = [false, true, false, true];
    assert_eq!(hear(failed), [twice, twice]);
    let snapshot = ExecutionEvent::TextSnapshot { text: text("c") };
    assert_eq!(hear(say("two", snapshot)), [twice, twice], "rebuilt");
}

/// Two names of one Subagent join, and the prompt that began its turn falls
/// away. The steer sent under one name is there once, and still a steer.
#[test]
fn a_steer_under_one_name_stays_one_once_two_join() {
    let [a, b] = ["a", "b"].map(|id| AgentKey::new(Provider::Claude, "root", id));
    let say = |key: &AgentKey, id: &str, event| ActivityEvent::Content {
        key: key.clone(),
        id: Some(id.into()),
        event,
    };
    let prompt = |key, text: &str| {
        let text = text.to_owned();
        say(key, &text.clone(), ExecutionEvent::Prompt { text })
    };
    let text = "b".repeat(150);
    let words = say(&b, "words", ExecutionEvent::TextDelta { text });
    let text = "c".repeat(150);
    let again = say(&b, "words", ExecutionEvent::TextSnapshot { text });
    for (from, to) in [(&a, &b), (&b, &a)] {
        let alias = ActivityEvent::Alias {
            from: from.clone(),
            to: to.clone(),
        };
        let mut activity = Activity::new(ActivityLimits {
            content_bytes_per_subject: 300,
            ..ActivityLimits::default()
        });
        activity.apply(ActivityInput::Connect { generation: 1 });
        let mut prompts = |event: &ActivityEvent| -> Vec<_> {
            let update = activity.apply(ActivityInput::Observe {
                generation: 1,
                event: event.clone(),
                at: Instant::now(),
            });
            assert!(!update.rejected, "{event:?}");
            let subject = activity.view().subject(&Subject::Subagent(a.clone())).unwrap();
            let blocks = subject.transcript().blocks().iter();
            let prompts = blocks.filter_map(|block| match &block.body {
                Body::Prompt(text) => Some((text.len(), block.steer)),
                _ => None,
            });
            prompts.collect()
        };
        prompts(&prompt(&a, &"a".repeat(200)));
        assert_eq!(prompts(&prompt(&a, "and")), [(200, false), (3, true)]);
        prompts(&words);
        assert_eq!(prompts(&alias), [(3, true)], "{from:?} is {to:?}");
        assert_eq!(prompts(&again), [(3, true)], "rebuilt: {from:?} is {to:?}");
        assert_eq!(prompts(&prompt(&b, "!")), [(3, true), (1, true)]);
    }
}

#[test]
fn a_record_streaming_into_a_trimmed_block_is_rebuilt_not_lost() {
    // The answer's paragraph opens in one record, another call's output
    // splits the stream, and the paragraph goes on in the next record.
    // Trimming the first record leaves only the second's words to show.
    let limits = ActivityLimits {
        content_bytes_per_subject: 300,
        ..ActivityLimits::default()
    };
    let mut activity = Activity::new(limits);
    let at = crate::clock::instant();
    let mut main = |input: Input| {
        activity.apply(ActivityInput::Main { input, at });
    };
    main(Input::Event(SessionEvent::TextDelta {
        text: "a".repeat(200),
    }));
    main(Input::Event(SessionEvent::ToolOutputDelta {
        id: "background".into(),
        text: "built".into(),
    }));
    main(Input::Event(SessionEvent::TextDelta {
        text: "b".repeat(150),
    }));
    let state = &activity.main;
    assert_eq!(state.revision, 1, "the split paragraph needs its replay");
    let Body::Paragraph { spans } = &state.transcript.blocks()[0].body else {
        panic!("one paragraph remains");
    };
    assert_eq!(spans[0].text, "b".repeat(150));
    check(state, limits, 0, 0, "Main");
}

/// A finished call keeps the provider's payload as its bounded preview,
/// not the payload (ADR 0032): the row reads the summary the payload gave
/// it, a rebuild reads the same row, and what the records keep is the
/// preview's size, not the payload's.
#[test]
fn a_finished_calls_payload_is_held_as_its_bounded_preview() {
    let limits = ActivityLimits::default();
    let mut activity = Activity::new(limits);
    activity.apply(ActivityInput::Connect { generation: 1 });
    let main = |activity: &mut Activity, event: SessionEvent| {
        activity.apply(ActivityInput::Main {
            input: Input::Event(event),
            at: crate::clock::instant(),
        });
    };
    let content = "x".repeat(400_000);
    main(
        &mut activity,
        SessionEvent::ToolStarted {
            id: "read".into(),
            name: "Read".into(),
            input: serde_json::json!({ "file_path": "src/big.rs" }),
        },
    );
    main(
        &mut activity,
        SessionEvent::ToolCompleted {
            id: "read".into(),
            output: String::new(),
            is_error: false,
            result: ToolResult::Structured {
                value: serde_json::json!({
                    "file": { "content": content, "numLines": 412 }
                }),
                duration_ms: Some(12),
            },
        },
    );

    let state = &activity.main;
    let tool = |transcript: &Transcript| transcript.tool("read").unwrap().clone();
    let row = tool(&state.transcript);
    assert_eq!(row.result_line.as_deref(), Some("412 lines"));
    let preview = row.structured_preview.as_ref().expect("a preview");
    assert!(preview.text.len() <= crate::transcript::TOOL_OUTPUT_BYTES);
    assert!(preview.omitted_bytes > 0);
    assert_eq!(
        tool(&rebuilt(state, limits)),
        row,
        "a rebuild reads the same row"
    );
    assert!(
        state.bytes < 100 * 1024,
        "the records keep {} bytes",
        state.bytes
    );
}

/// A rewind keeps rows that calls of the dropped turns landed on, and the
/// clock those turns set. Any later rebuild must keep them too.
#[test]
fn a_rebuild_after_a_rewind_reads_as_before_it() {
    let mut activity = Activity::default();
    let mut replay = |input: Input| {
        activity.apply(ActivityInput::Replay(input));
        activity.main.transcript.blocks().to_vec()
    };
    let prompt = |id: &str| {
        [
            Input::Prompt(id.into()),
            Input::PromptObservation {
                sent_at: "7:00 pm".into(),
                prompt_id: Some(id.into()),
            },
        ]
    };
    let call = |id: &str, name: &str, input: serde_json::Value| {
        Input::Event(SessionEvent::ToolStarted {
            id: id.into(),
            name: name.into(),
            input,
        })
    };
    let result = |id: &str| {
        Input::Event(SessionEvent::ToolCompleted {
            id: id.into(),
            output: "done".into(),
            is_error: false,
            result: ToolResult::Opaque,
        })
    };
    let visual = |id: &str, replace: bool| {
        let input = serde_json::json!({ "title": "t", "html": "<p>", "replace": replace });
        call(id, crate::visual::CLAUDE_NAME, input)
    };
    let _ = prompt("first").map(&mut replay);
    replay(call("slow", "Bash", serde_json::json!({ "command": "make" })));
    replay(visual("chart", false));
    replay(result("chart"));
    replay(Input::ClockObservation { at: "7:01 pm".into() });
    let _ = prompt("second").map(&mut replay);
    replay(visual("better", true));
    replay(result("better"));
    replay(result("slow"));
    replay(Input::Event(SessionEvent::TurnEnded {
        outcome: TurnOutcome::Interrupted,
        cost_usd: None,
    }));
    replay(Input::Event(SessionEvent::TextDelta { text: "late".into() }));
    let rewound = replay(Input::Rewind {
        prompt: "second".into(),
        dropped: 1,
    });
    let states = |blocks: &[Block]| -> Vec<String> {
        blocks
            .iter()
            .filter_map(|block| match &block.body {
                Body::Tool(tool) => Some(format!("{:?}", tool.state)),
                Body::Visual(visual) => Some(format!("replaced: {}", visual.replaced)),
                _ => None,
            })
            .collect()
    };
    assert_eq!(states(&rewound), ["Ok", "replaced: false"]);
    let _ = prompt("third").map(&mut replay);
    let spoken = replay(Input::Event(SessionEvent::Activity(ActivityEvent::MainContent {
        id: Some("message".into()),
        event: ExecutionEvent::Text { text: "words".into() },
    })));
    let rebuilt = replay(Input::Event(SessionEvent::Activity(ActivityEvent::MainContent {
        id: None,
        event: ExecutionEvent::Retract {
            ids: vec!["message".into()],
        },
    })));
    let read = |blocks: &[Block]| -> Vec<(Body, Option<String>, bool)> {
        let blocks = blocks.iter();
        blocks.map(|block| (block.body.clone(), block.at.clone(), block.steer)).collect()
    };
    assert_eq!(read(&rebuilt), read(&spoken[..spoken.len() - 1]));
}

/// What first tells of the agent `key` names: a log's word of one nothing
/// introduced is not taken for an agent's (`Activity::only_a_call`).
fn introduced(key: &AgentKey) -> ActivityEvent {
    ActivityEvent::Discovered(AgentInfo {
        description: Some("build it".into()),
        ..AgentInfo::new(key.clone())
    })
}

/// A turn that ends under one name of a Subagent, between a call of the
/// other name and what that call says next.
#[test]
fn joined_names_read_the_same_live_replayed_and_rebuilt() {
    use crate::thread_log::LogRecord;
    let [a, b] = ["a", "b"].map(|id| AgentKey::new(Provider::Claude, "root", id));
    let say = |key: &AgentKey, id: Option<&str>, event| ActivityEvent::Content {
        key: key.clone(),
        id: id.map(str::to_owned),
        event,
    };
    let started = say(
        &a,
        None,
        ExecutionEvent::ToolStarted {
            id: "call".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "make" }),
        },
    );
    let finished = |is_error, result| {
        say(
            &a,
            None,
            ExecutionEvent::ToolCompleted {
                id: "call".into(),
                output: "done".into(),
                is_error,
                result,
            },
        )
    };
    let known = introduced(&b);
    let words = say(&a, Some("words"), ExecutionEvent::Text { text: "words".into() });
    let unsaid = say(&a, None, ExecutionEvent::Retract { ids: vec!["words".into()] });
    let row = |activity: &Activity| {
        let subject = activity.view().subject(&Subject::Subagent(a.clone())).unwrap();
        let tool = subject.transcript().tool("call").unwrap();
        (tool.state.clone(), tool.background.is_some())
    };
    let done = finished(false, ToolResult::Opaque);
    let failed = finished(true, ToolResult::Opaque);
    let launched = finished(false, ToolResult::Background { task: "b-1".into() });
    // A call's own result says how it ended, before the join or after it.
    // One without a result ended with the turn: stopped, if that was.
    let (ok, error) = (Some(ToolState::Ok), Some(ToolState::Failed("done".into())));
    let cases = [
        (vec![done.clone()], vec![], ok.clone()),
        (vec![failed.clone()], vec![], error.clone()),
        (vec![launched.clone()], vec![], None),
        (vec![launched], vec![done.clone()], ok.clone()),
        (vec![], vec![], None),
        (vec![], vec![done], ok),
        (vec![], vec![failed], error),
    ];
    let ends = [
        (AgentStatus::Interrupted, ToolState::Stopped),
        (AgentStatus::Idle, ToolState::Unavailable),
        (AgentStatus::Failed, ToolState::Unavailable),
    ];
    for ((before, after, settled), (end, open)) in
        cases.into_iter().flat_map(|case| ends.clone().map(|end| (case.clone(), end)))
    {
        let state = settled.unwrap_or(open);
        let ended = ActivityEvent::Status { key: b.clone(), state: end };
        for (from, to) in [(&a, &b), (&b, &a)] {
            let alias = ActivityEvent::Alias {
                from: from.clone(),
                to: to.clone(),
            };
            let heard = [known.clone(), started.clone(), ended.clone()]
                .into_iter()
                .chain(before.clone())
                .chain([alias])
                .chain(after.clone())
                .chain([words.clone()]);
            let (mut live, mut replayed) = (Activity::default(), Activity::default());
            live.apply(ActivityInput::Connect { generation: 1 });
            for event in heard {
                live.apply(ActivityInput::Observe {
                    generation: 1,
                    event: event.clone(),
                    at: Instant::now(),
                });
                let line = LogRecord::of(&Input::Event(SessionEvent::Activity(event)), None);
                replayed.apply(ActivityInput::Replay(line.unwrap().input().unwrap()));
            }
            let case = format!("{end:?}, {before:?}, then {from:?} is {to:?}, then {after:?}");
            assert_eq!(row(&live).0, state, "{case}");
            assert_eq!(row(&live), row(&replayed), "{case}");
            let shown = row(&replayed);
            replayed.apply(ActivityInput::ReplayEvent(unsaid.clone()));
            assert_eq!(row(&replayed), shown, "rebuilt: {case}");
        }
    }
}

/// One name of a Subagent settles while a call of the other prints on. Once
/// the two join, the call still shows all it printed. It prints on, unless a
/// turn ended: then it runs no more.
#[test]
fn a_join_keeps_what_a_running_call_has_printed() {
    use crate::thread_log::LogRecord;
    let [a, b] = ["a", "b"].map(|id| AgentKey::new(Provider::Claude, "root", id));
    let say = |id: Option<&str>, event| ActivityEvent::Content {
        key: a.clone(),
        id: id.map(str::to_owned),
        event,
    };
    let prints = |text: &str| {
        let id = "call".into();
        say(None, ExecutionEvent::ToolOutputDelta { id, text: text.into() })
    };
    let prompt = |text: &str| say(None, ExecutionEvent::Prompt { text: text.into() });
    let started = say(
        None,
        ExecutionEvent::ToolStarted {
            id: "call".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "make" }),
        },
    );
    let hear = |live: &mut Activity, replayed: &mut Activity, event: ActivityEvent| {
        live.apply(ActivityInput::Observe {
            generation: 1,
            event: event.clone(),
            at: Instant::now(),
        });
        let line = LogRecord::of(&Input::Event(SessionEvent::Activity(event)), None);
        replayed.apply(ActivityInput::Replay(line.unwrap().input().unwrap()));
    };
    let rows = |activity: &Activity| -> Vec<(Body, bool)> {
        let subject = activity.view().subject(&Subject::Subagent(a.clone())).unwrap();
        let blocks = subject.transcript().blocks().iter();
        blocks.map(|block| (block.body.clone(), block.steer)).collect()
    };
    let call = |activity: &Activity| {
        let subject = activity.view().subject(&Subject::Subagent(a.clone())).unwrap();
        subject.transcript().tool("call").map(|tool| {
            let output = tool.output.as_ref().map(|output| output.text.clone());
            (tool.state.clone(), output, tool.result_line.clone())
        })
    };
    let shows = |state, output: &str, line: &str| Some((state, Some(output.into()), Some(line.into())));
    let settled = [
        (AgentStatus::NotLoaded, ToolState::Running),
        (AgentStatus::Unknown, ToolState::Running),
        (AgentStatus::Idle, ToolState::Unavailable),
        (AgentStatus::Failed, ToolState::Unavailable),
        (AgentStatus::Interrupted, ToolState::Stopped),
    ];
    for (state, reads) in settled {
        for (from, to) in [(&a, &b), (&b, &a)] {
            let case = format!("{state:?}, then {from:?} is {to:?}");
            let (mut live, mut replayed) = (Activity::default(), Activity::default());
            live.apply(ActivityInput::Connect { generation: 1 });
            let mut both = |event| {
                hear(&mut live, &mut replayed, event);
                assert_eq!(rows(&live), rows(&replayed), "{case}");
                (rows(&live), call(&live))
            };
            both(introduced(&a));
            both(introduced(&b));
            both(prompt("build it"));
            both(started.clone());
            both(ActivityEvent::Status { key: b.clone(), state });
            both(prints("one\ntw"));
            both(prints("o\nthr"));
            let before = both(prompt("quickly"));
            let joined = both(ActivityEvent::Alias { from: from.clone(), to: to.clone() });
            assert_eq!(joined.1, shows(reads.clone(), "one\ntwo\nthr", "thr"), "{case}");
            let printed = both(prints("ee"));
            if reads == ToolState::Running {
                assert_eq!(joined, before, "{case}");
                assert_eq!(printed.1, shows(reads.clone(), "one\ntwo\nthree", "three"), "{case}");
            } else {
                assert_eq!(printed, joined, "{case}");
            }
            both(say(Some("words"), ExecutionEvent::Text { text: "words".into() }));
            let ids = vec!["words".into()];
            let rebuilt = both(say(None, ExecutionEvent::Retract { ids }));
            assert_eq!(rebuilt, printed, "rebuilt: {case}");
        }
    }
}

/// What draws a Block knows it by its id, so a history made anew leaves the
/// Blocks it still has their own, though older ones were trimmed.
#[test]
fn a_rebuild_leaves_the_blocks_their_names() {
    let mut activity = Activity::new(ActivityLimits {
        content_bytes_per_subject: 400,
        ..ActivityLimits::default()
    });
    activity.apply(ActivityInput::Connect { generation: 1 });
    let mut say = |id: &str, event| {
        activity.apply(ActivityInput::Observe {
            generation: 1,
            event: ActivityEvent::MainContent { id: Some(id.into()), event },
            at: Instant::now(),
        });
        let blocks = activity.main.transcript.blocks().iter();
        blocks.map(|block| (block.id, block.markdown.clone())).collect::<Vec<_>>()
    };
    let mut before = Vec::new();
    for turn in 0..20 {
        before = say(&turn.to_string(), ExecutionEvent::Text { text: format!("{turn} {}\n\n", "w".repeat(40)) });
    }
    assert!(before.len() < 20, "older ones were trimmed");
    say("aside", ExecutionEvent::Text { text: "aside\n\n".into() });
    let after = say("aside", ExecutionEvent::Retract { ids: vec!["aside".into()] });
    assert_eq!(after, before[before.len() - after.len()..]);
}

/// A pane can hold pages of older history over what is kept here, and a
/// Block is known by its id whichever page it is on. So however often the
/// history is made anew, no Block takes the id of one that was trimmed.
#[test]
fn a_rebuild_names_no_block_as_an_older_one() {
    let mut activity = Activity::new(ActivityLimits {
        content_bytes_per_subject: 400,
        ..ActivityLimits::default()
    });
    activity.apply(ActivityInput::Connect { generation: 1 });
    let ids = |activity: &Activity| activity.main.transcript.blocks().iter().map(|block| block.id).collect::<Vec<_>>();
    let say = |activity: &mut Activity, id: &str, event| {
        activity.apply(ActivityInput::Observe {
            generation: 1,
            event: ActivityEvent::MainContent { id: Some(id.into()), event },
            at: Instant::now(),
        });
    };
    let mut older = Vec::new();
    for turn in 0..20 {
        let before = ids(&activity);
        say(&mut activity, &turn.to_string(), ExecutionEvent::Text { text: format!("{turn} {}\n\n", "w".repeat(40)) });
        older.extend(before.into_iter().filter(|id| !ids(&activity).contains(id)));
    }
    let newest_older = *older.iter().max().expect("older ones were trimmed");
    let check = |activity: &Activity, case: &str| {
        let now = ids(activity);
        assert!(!now.is_empty() && now.iter().all(|id| *id > newest_older), "{case}: {now:?} after {newest_older:?}");
    };
    say(&mut activity, "19", ExecutionEvent::TextSnapshot { text: "Said otherwise.\n\n".into() });
    check(&activity, "one is said otherwise");

    // To before a prompt no longer kept: nothing is left.
    activity.apply(ActivityInput::Main { input: Input::Rewind { prompt: "gone".into(), dropped: 20 }, at: Instant::now() });
    assert_eq!(ids(&activity), []);
    say(&mut activity, "blank", ExecutionEvent::TextDelta { text: "\n".into() });
    assert_eq!(ids(&activity), [], "the premise: it draws nothing yet");
    say(&mut activity, "blank", ExecutionEvent::TextSnapshot { text: "Words.".into() });
    check(&activity, "made anew from nothing");
}

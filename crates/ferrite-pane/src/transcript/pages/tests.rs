use std::{collections::HashSet, rc::Rc, sync::Arc};

use ferrite_core::transcript::{Block, Body, Input, Transcript};
use ferrite_core::SessionEvent;

use crate::pane::{AgentFace, AgentFaces, AgentRun, DisclosureId, WorkingTail};
use crate::transcript::rows::tests::{
    bash, complete, decision, open, prompt, running, settle, shape, text, READING,
};
use crate::transcript::rows::{Open, RowId, RowKind, RowShape, TranscriptRow, TranscriptRows};
use crate::transcript::stretch::Stretch;

/// The next of a fixed run of numbers: the same histories every time.
fn roll(seed: &mut u64, sides: u64) -> usize {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed % sides) as usize
}

fn start(transcript: &mut Transcript, id: &str, name: &str, input: serde_json::Value) {
    transcript.apply(Input::Event(SessionEvent::ToolStarted { id: id.into(), name: name.into(), input }));
}

/// The Thread's checkout, which the calls name their files in.
const CHECKOUT: &str = "/w";

/// One more thing said or done, of every kind that shapes rows.
fn happen(transcript: &mut Transcript, seed: &mut u64, at: usize) {
    let id = format!("call-{at}");
    match roll(seed, 20) {
        0 | 1 => {
            match roll(seed, 5) {
                0 => transcript.apply(Input::Wake(ferrite_core::wake::Wake {
                    text: "checks failed".into(),
                    outcome: ferrite_core::wake::Outcome::Failed,
                    summary: format!("wake {at}"),
                    source: Default::default(),
                })),
                _ => transcript.apply(Input::Prompt(format!("prompt {at}"))),
            };
            if roll(seed, 8) > 0 {
                transcript.apply(Input::PromptObservation {
                    sent_at: format!("2026-11-{:02}T10:00:00+00:00", 1 + at / 25),
                    prompt_id: None,
                });
            }
        }
        2 | 3 => complete(transcript, 1_000),
        4 => {
            transcript.apply(Input::Event(SessionEvent::TurnEnded {
                outcome: match roll(seed, 2) {
                    0 => ferrite_core::TurnOutcome::Interrupted,
                    _ => ferrite_core::TurnOutcome::Error("broke".into()),
                },
                cost_usd: None,
            }));
        }
        5..=7 => {
            let words = ["Said. ", "Said.\n\n", "- a point\n", "In `f1.rs`.\n\n", "See `src/f2.rs:3`.\n\n"];
            text(transcript, words[roll(seed, words.len() as u64)]);
        }
        8 => {
            transcript.apply(Input::Event(SessionEvent::ThinkingDelta { text: ["Hm.", " "][roll(seed, 2)].into() }));
        }
        9 => {
            transcript.apply(Input::Notice("noted".into()));
        }
        10 => start(
            transcript,
            &id,
            ferrite_core::next_steps::CLAUDE_NAME,
            serde_json::json!({ "next": ["Go on"] }),
        ),
        11 => {
            let html = serde_json::json!({ "title": "A chart", "html": "<p>chart</p>" });
            start(transcript, &id, ferrite_core::visual::CLAUDE_NAME, html);
            if roll(seed, 3) > 0 {
                settle(transcript, &id, roll(seed, 3) == 0);
            }
        }
        12 => {
            transcript.apply(Input::Event(SessionEvent::Progress {
                event: ferrite_core::progress::ProgressEvent::Compacted(Default::default()),
            }));
        }
        13 => {
            start(transcript, &id, "Bash", serde_json::json!({ "command": "cargo test" }));
            transcript.apply(Input::Event(SessionEvent::ToolOutputDelta {
                id,
                text: "running 3 tests\ntest a ... ok\n".into(),
            }));
        }
        _ => {
            const DELEGATE: &str = "mcp__ferrite__delegate_task";
            let names = ["Read", "Read", "Read", "Bash", "Agent", "Agent", DELEGATE, "TodoWrite", "AskUserQuestion"];
            let name = names[roll(seed, names.len() as u64)];
            let file = format!("{CHECKOUT}/{}/f{}.rs", ["src", "lib"][roll(seed, 2)], roll(seed, 4));
            let input = match name {
                "Read" => serde_json::json!({ "file_path": file }),
                "Bash" => serde_json::json!({ "command": "ls" }),
                _ => serde_json::json!({ "subject": "x" }),
            };
            start(transcript, &id, name, input);
            match roll(seed, 6) {
                0 => {}
                ends => settle(transcript, &id, ends == 1),
            }
        }
    }
}

/// A history of `length` things, and how the agents it started stand. In an
/// older log a turn may have no end: the next prompt opened one all the same.
fn history(seed: &mut u64, length: usize) -> (Vec<Block>, AgentFaces) {
    let mut transcript = Transcript::default();
    for at in 0..length {
        happen(&mut transcript, seed, at);
    }
    let mut blocks = transcript.blocks().to_vec();
    let mut agents = AgentFaces::default();
    for block in &mut blocks {
        block.steer &= roll(seed, 3) > 0;
        if let Body::Tool(tool) = &block.body {
            if matches!(tool.name.as_str(), "Agent" | "mcp__ferrite__delegate_task") && roll(seed, 4) > 0 {
                agents.insert(tool.call.clone(), face(seed));
            }
        }
    }
    (blocks, agents)
}

fn face(seed: &mut u64) -> AgentFace {
    let runs = [AgentRun::Running, AgentRun::Waiting, AgentRun::Done, AgentRun::Failed, AgentRun::Stopped];
    AgentFace {
        run: runs[roll(seed, 5)],
        summary: Some(format!("at {}", roll(seed, 100))),
        result: None,
        clock: None,
        on: None,
    }
}

/// `blocks` in pages, one now and then empty.
fn cut(blocks: &[Block], seed: &mut u64) -> Vec<Arc<[Block]>> {
    let mut pages = Vec::new();
    let mut rest = blocks;
    while !rest.is_empty() {
        let (page, after) = rest.split_at(roll(seed, 25).min(rest.len()));
        pages.push(page.into());
        rest = after;
    }
    pages
}

fn without_links_that_depend_on_load_order(rows: &TranscriptRows) -> Vec<TranscriptRow> {
    rows.rows()
        .iter()
        .map(|row| TranscriptRow {
            linked: None,
            ..(**row).clone()
        })
        .collect()
}

/// Wherever the pages' edges fall the rows are those of the Blocks end
/// to end: projected at once, as each older page comes above, or again
/// as folds open, a Decision waits, agents report and a turn starts.
#[test]
fn the_rows_do_not_depend_on_where_the_pages_are_cut() {
    let mut visuals = 0;
    for nth in 1..400u64 {
        let mut seed = nth.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let (blocks, agents) = history(&mut seed, 90);
        let blocks = &blocks[..];
        let every = |nth: usize| -> HashSet<DisclosureId> {
            let prompts = blocks.iter().filter(|block| matches!(block.body, Body::Prompt(_)));
            prompts.step_by(nth).map(|block| DisclosureId::Turn(block.id)).collect()
        };
        let gated = blocks.iter().rev().find_map(|block| match &block.body {
            Body::Tool(tool) => Some(tool.call.clone()),
            _ => None,
        });
        let mut later = agents.clone();
        for block in blocks {
            if let Body::Tool(tool) = &block.body {
                if agents.get(&tool.call).is_some() && roll(&mut seed, 3) == 0 {
                    later.insert(tool.call.clone(), face(&mut seed));
                }
            }
        }
        let unread = crate::transcript::Unread {
            id: "waits".into(),
            text: "And the docs".into(),
            steer: true,
            takes_back: true,
            sends_now: false,
            uploading: false,
        };
        let mut kept = TranscriptRows::default();
        let pages = cut(blocks, &mut seed);
        let shapes = [
            RowShape { tail: Some(decision(1)), ..shape() },
            RowShape {
                open: Open::These(every(2)),
                held_open: every(4),
                withheld: every(8)
                    .into_iter()
                    .flat_map(|fold| match fold {
                        DisclosureId::Turn(prompt) => [RowId::Divider(prompt), RowId::TurnFold(prompt)],
                        other => panic!("no fold: {other}"),
                    })
                    .collect(),
                live: Some(WorkingTail::starting(2)),
                agents: agents.clone(),
                ..shape()
            },
            RowShape {
                earlier: Some(crate::transcript::Earlier { copyable: true, unread: false, latest: true }),
                agents: agents.clone(),
                workspace: Some(CHECKOUT.into()),
                unread: vec![unread],
                ..running()
            },
            RowShape { agents: later.clone(), workspace: Some(CHECKOUT.into()), ..running() },
            RowShape { agents: later, workspace: Some(CHECKOUT.into()), pending_call: gated.clone(), ..running() },
            RowShape { open: Open::All, pending_call: gated, ..running() },
        ];
        for (at, shape) in shapes.iter().enumerate() {
            let case = format!("history {nth}, shape {at}");
            let whole = TranscriptRows::new(blocks, shape, READING);
            visuals += whole.visual_rows().len();
            kept.reconcile(pages.clone(), shape, READING);
            assert_eq!(kept.rows(), whole.rows(), "{case}, from the shape before");
            let paged = TranscriptRows::new(pages.clone(), shape, READING);
            assert_eq!(paged.rows(), whole.rows(), "{case}");
            for rows in [&kept, &paged] {
                assert_eq!(rows.live_anchor(), whole.live_anchor(), "{case}");
                assert_eq!(rows.hidden_by(), whole.hidden_by(), "{case}");
                assert_eq!(rows.visual_rows(), whole.visual_rows(), "{case}");
            }

            let mut held = TranscriptRows::default();
            for from in (0..pages.len()).rev() {
                held.reconcile(pages[from..].to_vec(), shape, READING);
                let whole = TranscriptRows::new(&*pages[from..].concat(), shape, READING);
                assert_eq!(
                    without_links_that_depend_on_load_order(&held),
                    without_links_that_depend_on_load_order(&whole),
                    "{case}, from page {from}"
                );
            }
        }
    }
    assert!(visuals > 0, "the histories hold visuals");
}

/// Pages of settled turns, and the running turn after them.
fn paged_turns(pages: usize) -> (Transcript, Vec<Arc<[Block]>>) {
    let mut transcript = Transcript::default();
    for turn in 0..pages * 5 {
        prompt(&mut transcript, "go");
        bash(&mut transcript, &format!("run-{turn}"));
        settle(&mut transcript, &format!("run-{turn}"), false);
        text(&mut transcript, "Done.");
        complete(&mut transcript, 1_000);
    }
    let blocks = transcript.blocks();
    let pages = blocks.chunks(blocks.len() / pages).map(Arc::from).collect();
    prompt(&mut transcript, "stream");
    (transcript, pages)
}

fn stretches(rows: &TranscriptRows) -> Vec<Rc<Stretch>> {
    rows.projected.stretches.clone()
}

/// The rows of an older page are projected once: not again as words
/// stream into the newest, nor as another page comes above it. A fold
/// opened in one page projects that page alone.
#[test]
fn an_unchanged_page_is_not_projected_again() {
    let (mut transcript, pages) = paged_turns(4);
    let settled = pages.iter().map(|page| page.len()).sum::<usize>();
    let held = |transcript: &Transcript, from: usize| {
        let newest = transcript.blocks()[settled..].into();
        pages[from..].iter().cloned().chain([newest]).collect::<Vec<_>>()
    };
    let mut rows = TranscriptRows::new(held(&transcript, 1), &running(), READING);
    let before = stretches(&rows);
    text(&mut transcript, "A word");
    rows.reconcile(held(&transcript, 1), &running(), READING);
    let after = stretches(&rows);
    assert_eq!(after.len(), 4);
    for (before, after) in before[..3].iter().zip(&after) {
        assert!(Rc::ptr_eq(before, after), "streamed");
    }

    rows.reconcile(held(&transcript, 0), &running(), READING);
    let above = stretches(&rows);
    // The page that was the first takes its first row's gap from the
    // page over it now; its other rows are the same.
    assert!(above[1].rows[1..].iter().zip(&after[0].rows[1..]).all(|(a, b)| Rc::ptr_eq(a, b)));
    assert!(Rc::ptr_eq(&above[2], &after[1]) && Rc::ptr_eq(&above[3], &after[2]), "a page above");

    let prompt = DisclosureId::Turn(pages[2][0].id);
    rows.reconcile(held(&transcript, 0), &RowShape { open: open(prompt), ..running() }, READING);
    let opened = stretches(&rows);
    let same: Vec<bool> = opened.iter().zip(&above).map(|(a, b)| Rc::ptr_eq(a, b)).collect();
    assert_eq!(same, [true, true, false, true, true]);
}

/// The links of an answer already held are those it had, whatever a page
/// that comes above it holds: none goes, none comes, and none points at
/// another file.
#[test]
fn an_older_page_changes_no_link() {
    let mut linked = 0;
    for nth in 1..400u64 {
        let mut seed = nth.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let (blocks, _) = history(&mut seed, 90);
        let pages = cut(&blocks, &mut seed);
        let shape = RowShape { workspace: Some(CHECKOUT.into()), ..shape() };
        let mut held = TranscriptRows::default();
        for from in (0..pages.len()).rev() {
            let before = held.clone();
            held.reconcile(pages[from..].to_vec(), &shape, READING);
            for was in before.rows().iter().filter(|row| row.linked.is_some()) {
                // An answer the page brought more of is another answer.
                let now = held.rows().iter().find(|now| now.id() == was.id() && now.source() == was.source());
                if let Some(now) = now {
                    linked += usize::from(was.linked().is_some_and(|text| Some(text.as_ref()) != was.source()));
                    assert_eq!(now.linked, was.linked, "history {nth}, from page {from}");
                }
            }
        }
    }
    assert!(linked > 0, "the histories hold links");
}

/// The live row names an agent that still works, though the turn after it on
/// its page never ended and one on the next page did.
#[test]
fn the_live_row_names_an_agent_on_an_older_page() {
    let mut transcript = Transcript::default();
    prompt(&mut transcript, "start one");
    start(&mut transcript, "atlas", "Agent", serde_json::json!({ "description": "Atlas" }));
    let agent = transcript.blocks()[1].id;
    prompt(&mut transcript, "and then");
    text(&mut transcript, "Looking.");
    let edge = transcript.blocks().len();
    prompt(&mut transcript, "and last");
    text(&mut transcript, "Done.");
    complete(&mut transcript, 1_000);
    let mut blocks = transcript.blocks().to_vec();
    blocks.iter_mut().for_each(|block| block.steer = false);
    let pages: Vec<Arc<[Block]>> = vec![blocks[..edge].into(), blocks[edge..].into()];
    let mut agents = AgentFaces::default();
    let run = AgentRun::Running;
    agents.insert("atlas".into(), AgentFace { run, summary: None, result: None, clock: None, on: None });
    let rows = TranscriptRows::new(pages, &RowShape { agents, ..running() }, READING);
    let live = rows.rows().last().expect("a live row");
    assert_eq!(live.kind(), RowKind::LiveTail);
    assert_eq!(live.blocks().iter().map(|block| block.id).collect::<Vec<_>>(), [agent]);
}

/// A row is named by its Block, so a page may not bring one that is held.
#[test]
#[should_panic(expected = "two Blocks are named")]
fn a_page_that_repeats_a_block_is_refused() {
    let (transcript, pages) = paged_turns(1);
    TranscriptRows::new(vec![pages[0].clone(), transcript.blocks().into()], &running(), READING);
}

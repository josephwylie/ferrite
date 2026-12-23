use std::{rc::Rc, sync::Arc};

use ferrite_core::transcript::{Block, Body, Input, Transcript};
use ferrite_core::SessionEvent;

use crate::pane::{DisclosureId, WorkingTail};
use crate::transcript::rows::tests::{
    bash, call, complete, decision, open, prompt, running, settle, shape, text, READING,
};
use crate::transcript::rows::{Open, RowShape, TranscriptRow, TranscriptRows};
use crate::transcript::stretch::Stretch;

/// The next of a fixed run of numbers: the same histories every time.
fn roll(seed: &mut u64, sides: u64) -> usize {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed % sides) as usize
}

/// One more thing said or done, of every kind that shapes rows.
fn happen(transcript: &mut Transcript, seed: &mut u64, at: usize) {
    let id = format!("call-{at}");
    let apply = |transcript: &mut Transcript, event| {
        transcript.apply(Input::Event(event));
    };
    match roll(seed, 16) {
        0 | 1 => {
            prompt(transcript, &format!("prompt {at}"));
            transcript.apply(Input::PromptObservation {
                sent_at: format!("2026-11-{:02}T10:00:00+00:00", 1 + at / 25),
                prompt_id: None,
            });
        }
        2 | 3 => complete(transcript, 1_000),
        4 => apply(
            transcript,
            SessionEvent::TurnEnded {
                outcome: match roll(seed, 2) {
                    0 => ferrite_core::TurnOutcome::Interrupted,
                    _ => ferrite_core::TurnOutcome::Error("broke".into()),
                },
                cost_usd: None,
            },
        ),
        5 | 6 | 7 => text(transcript, ["Said. ", "Said.\n\n", "- a point\n"][roll(seed, 3)]),
        8 => apply(transcript, SessionEvent::ThinkingDelta { text: ["Hm.", " "][roll(seed, 2)].into() }),
        9 => {
            transcript.apply(Input::Notice("noted".into()));
        }
        10 => apply(
            transcript,
            SessionEvent::ToolStarted {
                id,
                name: ferrite_core::next_steps::CLAUDE_NAME.into(),
                input: serde_json::json!({ "next": ["Go on"] }),
            },
        ),
        _ => {
            let names = ["Read", "Read", "Bash", "Bash", "Agent", "TodoWrite", "AskUserQuestion"];
            call(transcript, &id, names[roll(seed, names.len() as u64)]);
            match roll(seed, 6) {
                0 => {}
                ends => settle(transcript, &id, ends == 1),
            }
        }
    }
}

fn cut(blocks: &[Block], seed: &mut u64) -> Vec<Arc<[Block]>> {
    let mut pages = Vec::new();
    let mut rest = blocks;
    while !rest.is_empty() {
        let (page, after) = rest.split_at((1 + roll(seed, 24)).min(rest.len()));
        pages.push(page.into());
        rest = after;
    }
    pages
}

/// The rows but for an answer's links, which are its own stretch's.
fn unlinked(rows: &TranscriptRows) -> Vec<TranscriptRow> {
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
/// as folds open, a Decision waits and a turn starts.
#[test]
fn the_rows_do_not_depend_on_where_the_pages_are_cut() {
    for history in 1..400u64 {
        let mut seed = history.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut transcript = Transcript::default();
        for at in 0..90 {
            happen(&mut transcript, &mut seed, at);
        }
        let blocks = transcript.blocks();
        let prompts = blocks.iter().filter(|block| matches!(block.body, Body::Prompt(_)));
        let some = prompts.step_by(2).map(|block| DisclosureId::Turn(block.id)).collect();
        let mut kept = TranscriptRows::default();
        let pages = cut(blocks, &mut seed);
        let live = |shape: RowShape| RowShape { earlier: Some(crate::transcript::Earlier { copyable: true }), ..shape };
        for shape in [
            RowShape { tail: Some(decision(1)), ..shape() },
            RowShape { open: Open::These(some), live: Some(WorkingTail::starting(2)), ..shape() },
            live(running()),
            RowShape { open: Open::All, pending_call: Some("call-88".into()), ..running() },
        ] {
            let whole = TranscriptRows::new(blocks, &shape, READING);
            kept.reconcile(pages.clone(), &shape, READING);
            assert_eq!(unlinked(&kept), unlinked(&whole), "history {history}");
            let paged = TranscriptRows::new(pages.clone(), &shape, READING);
            assert_eq!(unlinked(&paged), unlinked(&whole), "history {history}");
            assert_eq!(paged.live_anchor(), whole.live_anchor());
            assert_eq!(paged.hidden_by(), whole.hidden_by());
            assert_eq!(paged.visual_rows(), whole.visual_rows());

            let mut held = TranscriptRows::default();
            for from in (0..pages.len()).rev() {
                held.reconcile(pages[from..].to_vec(), &shape, READING);
                let whole = TranscriptRows::new(&*pages[from..].concat(), &shape, READING);
                assert_eq!(unlinked(&held), unlinked(&whole), "history {history}, from page {from}");
            }
        }
    }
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
    assert_eq!(same, [true, true, false, true, false]);
}

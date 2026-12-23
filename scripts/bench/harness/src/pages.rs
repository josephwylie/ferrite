//! `pages`: a transcript's own view, holding a long history in pages, as
//! words stream into its newest page.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrite_core::transcript::{Block, HighlightRequest, Highlighter, Input, Transcript};
use ferrite_core::{SessionEvent, ThreadId, ToolResult, TurnOutcome};
use ferrite_pane::pane::{working_tail, WorkingFacts};
use ferrite_pane::preview::Preview;
use ferrite_pane::transcript::{TranscriptBody, TranscriptPresentation, TranscriptView};
use gpui::{AppContext as _, Entity};

use crate::scenarios::{ms, percentile};
use crate::window::Window;
use crate::{fixture, median, Sample};

const PAGE_BLOCKS: usize = 200;

const DELTAS: usize = 120;

struct Plain;

impl Highlighter for Plain {
    fn request(&self, _: HighlightRequest) {}
}

/// The view, and what its Pane holds for it from one delta to the next.
#[derive(Clone)]
struct Shown {
    view: Entity<TranscriptView>,
    presentation: TranscriptPresentation<'static>,
    preview: Preview,
}

impl Shown {
    fn new(cx: &mut gpui::App) -> Self {
        let (thread, preview) = (ThreadId::new(1), Preview::new(cx));
        Self {
            presentation: TranscriptPresentation {
                solo: true,
                ..TranscriptPresentation::plain(thread, "bench".into(), cx)
            },
            view: cx.new(|cx| {
                TranscriptView::empty(thread, "bench".into(), preview.clone(), Default::default(), cx)
            }),
            preview,
        }
    }
}

/// One Thread's history: its older Blocks in pages, and the newest page,
/// which its running turn grows.
struct History {
    transcript: Transcript,
    older: Vec<Arc<[Block]>>,
    calls: usize,
}

impl History {
    fn new(older: usize) -> Self {
        let mut this = Self {
            transcript: Transcript::with_capacity(Arc::new(Plain), usize::MAX),
            older: Vec::new(),
            calls: 0,
        };
        while this.transcript.blocks().len() < older * PAGE_BLOCKS {
            this.settled_turn();
        }
        this.transcript.apply(Input::Prompt("Walk the reconcile path and report.".into()));
        this.older = this.transcript.blocks()[..older * PAGE_BLOCKS]
            .chunks(PAGE_BLOCKS)
            .map(Arc::from)
            .collect();
        for paragraph in 0..100 {
            this.read();
            this.say(&format!("{}\n\n", fixture::answer_paragraph(paragraph)));
        }
        this.say("SEEDEND streaming");
        this
    }

    fn settled_turn(&mut self) {
        self.transcript.apply(Input::Prompt(format!("What did step {} move?", self.calls)));
        self.read();
        self.read();
        self.say(&fixture::answer_paragraph(self.calls));
        self.event(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        });
        self.transcript.apply(Input::CompletionObservation {
            elapsed_ms: 2_000,
            completed_at: "2026-11-09T20:01:30+00:00".into(),
            input_tokens: None,
            output_tokens: None,
            account: None,
        });
    }

    fn read(&mut self) {
        let files = fixture::checkout_files();
        let id = format!("toolu_{}", self.calls);
        self.event(SessionEvent::ToolStarted {
            id: id.clone(),
            name: "Read".into(),
            input: serde_json::json!({ "file_path": files[self.calls % files.len()] }),
        });
        self.event(SessionEvent::ToolCompleted {
            id,
            output: "   1\tpub fn reconcile() {}".repeat(60),
            is_error: false,
            result: ToolResult::Opaque,
        });
        self.calls += 1;
    }

    fn say(&mut self, text: &str) {
        self.event(SessionEvent::TextDelta { text: text.into() });
    }

    fn event(&mut self, event: SessionEvent) {
        self.transcript.apply(Input::Event(event));
    }

    /// Hand the view the newest `older` pages and the newest Blocks, as a Pane
    /// does. The time is the view's own, before the frame.
    fn show(&self, older: usize, shown: &Shown, cx: &mut gpui::App) -> Duration {
        shown.view.update(cx, |view, cx| {
            let started = Instant::now();
            view.reconcile(
                TranscriptPresentation {
                    content_revision: (self.transcript.revision(), older as u64),
                    working: working_tail(WorkingFacts {
                        transcript: &self.transcript,
                        thread: shown.presentation.thread,
                        starting: None,
                        solo: true,
                        focused: true,
                        reduce_motion: false,
                    }),
                    ..shown.presentation.clone()
                },
                || {
                    let newest = &self.transcript.blocks()[self.older.len() * PAGE_BLOCKS..];
                    let mut pages = self.older[self.older.len() - older..].to_vec();
                    pages.push(newest.into());
                    TranscriptBody {
                        pages,
                        preview: shown.preview.clone(),
                        expanded: Default::default(),
                        target: None,
                    }
                },
                Default::default(),
                cx,
            );
            started.elapsed()
        })
    }
}

/// Stream `DELTAS` words into the newest page under `older` older ones, which
/// come one at a time first, each above what is held.
pub fn stream(older: usize) -> Sample {
    let mut history = History::new(older);
    let mut shown = None;
    let mut window = Window::holding(|_, cx| shown.insert(Shown::new(cx)).view.clone().into());
    let shown = shown.expect("the window built its content");
    let mut sample = Sample::default();
    window.update(|cx| history.show(0, &shown, cx));
    let mut added = Vec::new();
    for held in 1..=older {
        window.step();
        let started = Instant::now();
        window.update(|cx| history.show(held, &shown, cx));
        added.push(ms(started.elapsed()));
    }
    window.run_for(Duration::from_secs(1));
    if !window.answer_shows("SEEDEND") {
        eprintln!("bench: the seeded transcript was never drawn");
        sample.errors += 1;
    }
    let oldest = history.transcript.blocks()[0].id;
    let (rows, holds) = window.update(|cx| {
        let view = shown.view.read(cx);
        (view.scroll().list_state().item_count(), view.holds_block(oldest))
    });
    if !holds {
        eprintln!("bench: the oldest page has no rows");
        sample.errors += 1;
    }
    window.shot("pages-seeded");

    let (mut taken, mut whole) = (Vec::new(), Vec::new());
    for delta in 0..DELTAS {
        let word = format!("w{delta:04}");
        history.say(&format!(" {word}"));
        let started = Instant::now();
        taken.push(ms(window.update(|cx| history.show(older, &shown, cx))));
        whole.push(ms(started.elapsed()));
        if !window.answer_shows(&word) {
            sample.errors += 1;
        }
        window.step();
    }
    window.shot("pages-end");
    sample.set("delta_ms", median(&whole));
    sample.set("delta_p90_ms", percentile(&whole, 0.9));
    sample.set("delta_reconcile_ms", median(&taken));
    sample.set("page_added_ms", median(&added));
    sample.work = format!(
        "{} deltas into {} Blocks, {older} older pages of {PAGE_BLOCKS}, {rows} rows",
        whole.len(),
        history.transcript.blocks().len() - older * PAGE_BLOCKS,
    );
    sample
}

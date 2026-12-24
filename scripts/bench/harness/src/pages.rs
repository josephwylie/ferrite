//! `pages`: a transcript's own view, holding a long history in pages, as
//! words stream into its newest page. `agents`: the same view, as its running
//! Subagents report their progress.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrite_core::transcript::{Block, HighlightRequest, Highlighter, Input, Transcript};
use ferrite_core::{SessionEvent, ThreadId, ToolResult, TurnOutcome};
use ferrite_pane::pane::{working_tail, AgentFace, AgentFaces, AgentRun, DisclosureId, WorkingFacts};
use ferrite_pane::preview::Preview;
use ferrite_pane::transcript::{TranscriptBody, TranscriptPresentation, TranscriptView};
use gpui::{AppContext as _, Entity};

use crate::scenarios::{ms, percentile};
use crate::window::Window;
use crate::{fixture, median, Sample};

const PAGE_BLOCKS: usize = 200;

const DELTAS: usize = 120;

/// The running turn's Subagents still at work, each on a row of its own in
/// view. The last is the one that reports.
const RUNNING: usize = 4;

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
    /// Every Subagent its calls started, and what stands open.
    agents: AgentFaces,
    open: Option<DisclosureId>,
    /// How often `open` changed.
    opened: u64,
}

impl History {
    fn empty() -> Self {
        Self {
            transcript: Transcript::with_capacity(Arc::new(Plain), usize::MAX),
            older: Vec::new(),
            calls: 0,
            agents: AgentFaces::default(),
            open: None,
            opened: 0,
        }
    }

    /// The first `older` pages of what was said until now are the older ones.
    fn page(&mut self, older: usize) {
        self.older = self.transcript.blocks()[..older * PAGE_BLOCKS]
            .chunks(PAGE_BLOCKS)
            .map(Arc::from)
            .collect();
    }

    fn new(older: usize) -> Self {
        let mut this = Self::empty();
        while this.transcript.blocks().len() < older * PAGE_BLOCKS {
            this.settled_turn();
        }
        this.transcript.apply(Input::Prompt("Walk the reconcile path and report.".into()));
        this.page(older);
        for paragraph in 0..100 {
            this.read();
            this.say(&format!("{}\n\n", fixture::answer_paragraph(paragraph)));
        }
        this.say("SEEDEND streaming");
        this
    }

    /// Settled turns that each started a Subagent, and under them a turn that
    /// waits for `RUNNING` more.
    fn delegating(older: usize) -> Self {
        let mut this = Self::empty();
        while this.transcript.blocks().len() < older * PAGE_BLOCKS {
            this.transcript.apply(Input::Prompt(format!("Hand step {} over.", this.calls)));
            this.agent(AgentRun::Done);
            this.answer_and_end();
        }
        this.transcript.apply(Input::Prompt("Hand the rest over.".into()));
        this.page(older);
        for paragraph in 0..95 {
            this.read();
            this.say(&format!("{}\n\n", fixture::answer_paragraph(paragraph)));
        }
        this.running_agents();
        this.say("SEEDEND waiting");
        this
    }

    /// One turn over every page, settled, that left a Subagent at work.
    fn one_turn(older: usize) -> Self {
        let mut this = Self::empty();
        this.transcript.apply(Input::Prompt("Walk every step.".into()));
        while this.transcript.blocks().len() < (older + 1) * PAGE_BLOCKS - 5 {
            this.say(&format!("{}\n\n", fixture::answer_paragraph(this.calls)));
            this.read();
        }
        this.page(older);
        this.agent(AgentRun::Running);
        this.say("SEEDEND settled");
        this.end();
        this
    }

    fn settled_turn(&mut self) {
        self.transcript.apply(Input::Prompt(format!("What did step {} move?", self.calls)));
        self.read();
        self.read();
        self.answer_and_end();
    }

    fn answer_and_end(&mut self) {
        self.say(&fixture::answer_paragraph(self.calls));
        self.end();
    }

    fn end(&mut self) {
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

    fn running_agents(&mut self) {
        for _ in 0..RUNNING {
            self.say("One more.\n\n");
            self.agent(AgentRun::Running);
        }
    }

    /// A background Subagent, whose call returned at once.
    fn agent(&mut self, run: AgentRun) {
        let id = format!("toolu_{}", self.calls);
        self.event(SessionEvent::ToolStarted {
            id: id.clone(),
            name: "Agent".into(),
            input: serde_json::json!({ "description": format!("Step {}", self.calls), "prompt": "Do it." }),
        });
        self.event(SessionEvent::ToolCompleted {
            id: id.clone(),
            output: "Async agent launched".into(),
            is_error: false,
            result: ToolResult::Opaque,
        });
        self.stands(id, run, "Reading the step");
        self.calls += 1;
    }

    fn stands(&mut self, call: String, run: AgentRun, summary: &str) {
        self.agents.insert(
            call,
            AgentFace {
                run,
                summary: Some(summary.into()),
                result: None,
                clock: None,
                on: None,
            },
        );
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
                    content_revision: (self.transcript.revision(), older as u64, 0),
                    agents: self.agents.clone(),
                    display_revision: self.opened,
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
                        expanded: self.open.iter().cloned().collect(),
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

/// The view in a window, all of `history` in it: its `older` pages came one at
/// a time, each above what was held.
struct Stage {
    history: History,
    older: usize,
    shown: Shown,
    window: Window,
    sample: Sample,
    rows: usize,
}

impl Stage {
    fn new(history: History) -> Self {
        let older = history.older.len();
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
        sample.set("page_added_ms", median(&added));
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
        Self { history, older, shown, window, sample, rows }
    }

    /// Show what `change` did to the history, `DELTAS` times over; it answers
    /// where the text it changed is drawn, and that text.
    fn time(&mut self, name: &str, mut change: impl FnMut(&mut History, usize) -> (&'static str, String)) {
        let (mut taken, mut whole) = (Vec::new(), Vec::new());
        for at in 0..DELTAS {
            let (selector, text) = change(&mut self.history, at);
            let started = Instant::now();
            taken.push(ms(self.window.update(|cx| self.history.show(self.older, &self.shown, cx))));
            whole.push(ms(started.elapsed()));
            if !self.window.text(selector).iter().any(|line| line.contains(&text)) {
                self.sample.errors += 1;
            }
            self.window.step();
        }
        self.sample.set(&format!("{name}_ms"), median(&whole));
        self.sample.set(&format!("{name}_p90_ms"), percentile(&whole, 0.9));
        self.sample.set(&format!("{name}_reconcile_ms"), median(&taken));
    }

    fn done(mut self, what: &str) -> Sample {
        self.window.shot("pages-end");
        self.sample.work = format!(
            "{DELTAS} {what} into {} Blocks, {} older pages of {PAGE_BLOCKS}, {} rows",
            self.history.transcript.blocks().len() - self.older * PAGE_BLOCKS,
            self.older,
            self.rows,
        );
        self.sample
    }
}

/// Stream words into the newest page under `older` older ones.
pub fn stream(older: usize) -> Sample {
    let mut stage = Stage::new(History::new(older));
    stage.time("delta", |history, at| {
        let word = format!("w{at:04}");
        history.say(&format!(" {word}"));
        ("transcript-answer", word)
    });
    stage.done("deltas")
}

/// A Subagent of the running turn says what it does now, `older` pages of
/// turns that started others held. Then a call in view opens and shuts.
pub fn agents(older: usize) -> Sample {
    let mut stage = Stage::new(History::delegating(older));
    stage.time("progress", progress);
    let read = DisclosureId::Tool(format!("toolu_{}", stage.history.calls - RUNNING - 1));
    stage.time("open", |history, at| {
        history.open = (at % 2 == 0).then(|| read.clone());
        history.opened += 1;
        ("transcript-answer", "SEEDEND".into())
    });
    stage.done("progress lines")
}

/// The same with one settled turn over all the pages, its fold shut.
pub fn turn(older: usize) -> Sample {
    let mut stage = Stage::new(History::one_turn(older));
    stage.time("progress", progress);
    stage.done("progress lines")
}

fn progress(history: &mut History, at: usize) -> (&'static str, String) {
    let line = format!("Reading part {at:04}");
    history.stands(format!("toolu_{}", history.calls - 1), AgentRun::Running, &line);
    ("agent-detail", line)
}

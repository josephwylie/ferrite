//! A fold cut in two: what the part after the cut needs to go on as if the
//! part before were still there. Its rows that are still open come from the
//! lines that made them (`open`); the rest is a `Standing`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{
    Block, BlockId, Body, Compacted, Input, Progress, Runtime, Status, ToolState, Transcript,
    TurnOutcome, TurnState, VISUAL_UNFINISHED,
};
use crate::progress::Phase;
use crate::visual;
use crate::SessionEvent;

/// How a fold stood where it was cut.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Standing {
    status: Status,
    turn_outcome: Option<TurnOutcome>,
    /// The next report of the same phase draws nothing.
    phase: Option<Phase>,
    detail: String,
    clock: Option<String>,
    /// The turn that runs has its prompt, so another only steers it.
    prompted: bool,
    past_prompted: bool,
    compacting: bool,
    /// The calls still open that a turn or a Session ended without.
    unfinished: Vec<String>,
    /// Those that were stopped.
    stopped: Vec<String>,
}

/// What later lines still land on.
#[derive(Debug, Default)]
pub(crate) struct Open {
    pub(crate) rows: BTreeSet<BlockId>,
    /// The calls of those rows.
    pub(crate) calls: BTreeSet<String>,
    /// Those that may yet start, already told how they went.
    pub(crate) early: BTreeSet<String>,
}

impl Standing {
    pub(crate) fn turn_state(&self) -> TurnState {
        TurnState {
            status: self.status,
            prompted: self.prompted,
        }
    }
}

impl Transcript {
    /// `open`: what is kept.
    pub(crate) fn standing(&self, open: &Open) -> Standing {
        let kept = || {
            let rows = self.blocks.iter();
            rows.filter(|block| open.rows.contains(&block.id))
        };
        let calls_in = |state: ToolState| {
            kept().filter_map(move |block| match &block.body {
                Body::Tool(tool) if tool.state == state => Some(tool.call.clone()),
                _ => None,
            })
        };
        let visuals = kept().filter_map(|block| match &block.body {
            Body::Visual(visual) if unfinished(visual) => Some(visual.id.clone()),
            _ => None,
        });
        Standing {
            status: self.turn_state().status,
            turn_outcome: self.turn_outcome.clone(),
            phase: self.progress.phase,
            detail: self.progress.detail.clone(),
            clock: self.clock.clone(),
            prompted: self.prompted,
            past_prompted: self.past_prompted,
            compacting: self.compacting(),
            unfinished: visuals.chain(calls_in(ToolState::Unavailable)).collect(),
            stopped: calls_in(ToolState::Stopped).collect(),
        }
    }

    /// Go on from `standing`, with the rows still open here, unseen (`set_unseen`).
    pub(crate) fn go_on_from(&mut self, standing: Standing) {
        self.status = standing.status;
        self.turn_outcome = standing.turn_outcome;
        self.progress.phase = standing.phase;
        self.progress.detail = standing.detail;
        self.clock = standing.clock;
        self.prompted = standing.prompted;
        self.past_prompted = standing.past_prompted;
        if !standing.compacting {
            while self.settle_compaction().is_some() {}
        }
        for block in &mut self.blocks {
            match &mut block.body {
                Body::Visual(visual) if standing.unfinished.contains(&visual.id) => {
                    visual.status = visual::Status::Failed(VISUAL_UNFINISHED.into());
                }
                Body::Tool(tool) if standing.unfinished.contains(&tool.call) => {
                    tool.state = ToolState::Unavailable;
                }
                Body::Tool(tool) if standing.stopped.contains(&tool.call) => {
                    tool.state = ToolState::Stopped;
                }
                _ => {}
            }
        }
    }

    pub(crate) fn open(&self) -> Open {
        let mut open = Open::default();
        let turn = self
            .blocks
            .iter()
            .rposition(|block| matches!(block.body, Body::Prompt(_)));
        // A visual may yet be replaced by the next to come, and by the one
        // after it that has not shown so far.
        let mut replaceable = true;
        // Past one that still draws every visual stays: what replaced one of
        // them would replace that one, were it not here.
        let draws = |block: &Block| {
            matches!(&block.body, Body::Visual(visual) if matches!(
                visual.status,
                visual::Status::Drawing | visual::Status::Checking
            ))
        };
        let first_drawn = self.blocks.iter().position(draws);
        // The one that a report yet to come lands on.
        let mut last_compaction = true;
        for (at, block) in self.blocks.iter().enumerate().rev() {
            let call = match &block.body {
                Body::Tool(tool)
                    if tool.state == ToolState::Running
                        // A result still settles one that a join ended, and
                        // is told with all that led to it.
                        || !self.cut_off.contains(&tool.call)
                            && tool.background.is_some()
                            && matches!(
                                tool.state,
                                ToolState::Stopped | ToolState::Unavailable
                            ) =>
                {
                    Some(&tool.call)
                }
                Body::Visual(visual) => {
                    let past = first_drawn.is_some_and(|first| first <= at);
                    if !past && (visual.replaced || !replaceable) {
                        continue;
                    }
                    replaceable = visual.status != visual::Status::Shown;
                    Some(&visual.id)
                }
                Body::Compaction(compaction) => {
                    let last = std::mem::take(&mut last_compaction);
                    let unreported = compaction.report == Compacted::default();
                    let reports = last && unreported && turn.is_none_or(|turn| turn < at);
                    if !compaction.running && !reports {
                        continue;
                    }
                    None
                }
                _ => continue,
            };
            open.rows.insert(block.id);
            open.calls.extend(call.cloned());
        }
        let early = self.orphan_results.iter().map(|(call, _)| call);
        let denied = self.denied.iter().filter(|call| !self.draws(call));
        open.early = early.chain(denied).cloned().collect();
        let placed_later = self.pending_next_steps.iter();
        open.calls.extend(placed_later.map(|steps| steps.call.clone()));
        open
    }

    /// The thought still being written: its heading tells what goes on.
    pub(crate) fn thinks(&self) -> Option<BlockId> {
        let last = self.blocks.last().filter(|_| self.thinking_open);
        last.map(|block| block.id).or(self.latest_reasoning_part)
    }

    /// Whether call `id` has left its row here, or its next steps.
    pub(crate) fn has_call(&self, id: &str) -> bool {
        self.draws(id) || self.is_next_steps_call(id)
    }

    /// The row that shows the summary of calls `ids`.
    pub(crate) fn captioned(&self, ids: &[String]) -> Option<BlockId> {
        let mut rows = self.blocks.iter().rev();
        let row =
            rows.find(|block| matches!(&block.body, Body::Tool(tool) if ids.contains(&tool.call)));
        row.map(|block| block.id)
    }

    /// Whether `input` begins a Block whatever came before it, so that a fold
    /// can be cut there.
    pub(crate) fn begins(&self, input: &Input) -> bool {
        match input {
            Input::Prompt(_) | Input::Wake(_) => true,
            Input::Event(SessionEvent::ToolStarted { id, name, .. }) => {
                !crate::next_steps::is_tool(name)
                    && !self.draws(id)
                    // An answer reads on across one that draws no row, and
                    // is one page's.
                    && super::tools::policy(name).grouping != super::tools::Grouping::StateOnly
                    // What says when a prompt was sent comes after it.
                    && !matches!(self.blocks.last(), Some(Block { body: Body::Prompt(_), .. }))
            }
            _ => false,
        }
    }

    /// What of a turn runs, and what the end of its Session ends beside rows.
    pub(crate) fn ran(&self) -> (bool, bool, Progress) {
        let streams = matches!(self.status, Status::Streaming | Status::Blocked);
        (streams, self.prompted, self.progress.clone())
    }

    /// Take the next phase for a new one: it is known to change a row here.
    pub(crate) fn forget_phase(&mut self) {
        self.progress.phase = None;
    }

    /// The unseen rows that changed since last asked.
    pub(crate) fn landed(&mut self) -> BTreeSet<BlockId> {
        std::mem::take(&mut self.landed)
    }

    /// Nothing landed on an unseen row by its being drawn again, but on a
    /// compaction: words told whole since may make a report that changed no
    /// phase in `was` one that does, which settles it.
    pub(crate) fn drawn_again(&mut self, was: &Transcript) {
        let runs = |block: &&Block| matches!(&block.body, Body::Compaction(it) if it.running);
        let ran: BTreeSet<_> = was.unseen().iter().filter(runs).map(|row| row.id).collect();
        let unseen = self.unseen().iter();
        let settled = unseen.filter(|row| ran.contains(&row.id) && !runs(row));
        self.landed = settled.map(|row| row.id).collect();
    }

    /// How long `call` ran is known now, which its row shows.
    pub(crate) fn timed(&mut self, call: &str) {
        let of = |block: &&Block| block.body.call().is_some_and(|of| of == call);
        let row = self.unseen().iter().rfind(of).map(|row| row.id);
        self.landed.extend(row);
    }

    /// Drop every Block, for a rebuild to draw those still open.
    pub(crate) fn shed(&mut self) {
        self.blocks.clear();
        self.unseen = 0;
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Transcript {
    /// What a later input reads that neither a row nor a reader shows.
    /// `started`: the calls that did, which take no refusal and no result that
    /// came before them any more (`SubjectState::cut` forgets both).
    pub(crate) fn carried(
        &self,
        calls: &BTreeSet<String>,
        started: &BTreeSet<String>,
    ) -> Vec<(&'static str, String)> {
        let orphans = self.orphan_results.iter().map(|(call, _)| call);
        let orphans: Vec<_> = orphans.filter(|call| !started.contains(*call)).collect();
        let steps = self.pending_next_steps.as_ref().map(|steps| &steps.call);
        vec![
            ("prompted", format!("{:?}", self.prompted)),
            ("past_prompted", format!("{:?}", self.past_prompted)),
            ("last_report", format!("{:?}", self.last_report)),
            ("last_input_report", format!("{:?}", self.last_input_report)),
            ("live output", format!("{:?}", self.live)),
            (
                "denied",
                format!(
                    "{:?}",
                    self.denied
                        .iter()
                        .filter(|call| !started.contains(*call))
                        .collect::<Vec<_>>()
                ),
            ),
            ("orphan results", format!("{orphans:?}")),
            ("next steps", format!("{steps:?}")),
            ("running", format!("{:?}", self.running())),
            ("compacting", format!("{:?}", self.compacting())),
            ("output tails", format!("{:?}", self.output_tails.keys())),
            ("test counts", format!("{:?}", self.test_counts.keys())),
            (
                "summary_index",
                format!("{:?}", self.summary_index.filter(|_| self.thinking_open)),
            ),
            ("thinking_open", format!("{:?}", self.thinking_open)),
            (
                "open section",
                format!("{:?}", self.section.block().is_some()),
            ),
            (
                "cut_off",
                format!("{:?}", self.cut_off.intersection(calls).collect::<Vec<_>>()),
            ),
        ]
    }
}

impl Runtime {
    /// This, which a log says, with what no log says from `live`.
    pub(crate) fn live_as(self, live: Runtime) -> Self {
        Self {
            status: live.covered.map_or(self.status, |_| live.status),
            covered: live.covered.map(|_| self.status),
            turn_started: live.turn_started,
            settled_at: live.settled_at,
            live: live.live,
            session: live.session,
            ..self
        }
    }

    /// Take the calls that run in `transcript` for those that do.
    pub(crate) fn run_calls_of(&mut self, transcript: &Transcript) {
        self.running_calls = transcript.runtime().running_calls;
    }
}

fn unfinished(visual: &visual::Visual) -> bool {
    matches!(&visual.status, visual::Status::Failed(why) if why == VISUAL_UNFINISHED)
}

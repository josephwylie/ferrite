//! A fold cut in two: what the part after the cut needs to go on as if the
//! part before were still there. Its rows that are still open come from the
//! lines that made them (`open`); the rest is a `Standing`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{
    Block, BlockId, Body, Compacted, Input, Status, ToolState, Transcript, TurnOutcome,
    VISUAL_UNFINISHED,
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
    compacting: bool,
    /// The calls still held that a turn or a Session ended without.
    unfinished: Vec<String>,
    /// Those that were stopped.
    stopped: Vec<String>,
}

impl Standing {
    /// The Subject has rows open under another name, where `other` stood.
    pub(crate) fn join(&mut self, other: &Self) {
        self.compacting |= other.compacting;
        self.unfinished.extend_from_slice(&other.unfinished);
        self.stopped.extend_from_slice(&other.stopped);
    }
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

impl Transcript {
    /// `open`: what is still held.
    pub(crate) fn standing(&self, open: &Open) -> Standing {
        let held = || {
            let rows = self.blocks.iter();
            rows.filter(|block| open.rows.contains(&block.id))
        };
        let stands = |state: ToolState| {
            held().filter_map(move |block| match &block.body {
                Body::Tool(tool) if tool.state == state => Some(tool.call.clone()),
                _ => None,
            })
        };
        let visuals = held().filter_map(|block| match &block.body {
            Body::Visual(visual) if unfinished(visual) => Some(visual.id.clone()),
            _ => None,
        });
        Standing {
            status: self.status,
            turn_outcome: self.turn_outcome.clone(),
            phase: self.progress.phase,
            detail: self.progress.detail.clone(),
            clock: self.clock.clone(),
            prompted: self.prompted,
            compacting: self.compacting(),
            unfinished: visuals.chain(stands(ToolState::Unavailable)).collect(),
            stopped: stands(ToolState::Stopped).collect(),
        }
    }

    /// Go on from `standing`, with the rows still open held (`hide`).
    pub(crate) fn stand(&mut self, standing: Standing) {
        self.status = standing.status;
        self.turn_outcome = standing.turn_outcome;
        self.progress.phase = standing.phase;
        self.progress.detail = standing.detail;
        self.clock = standing.clock;
        self.prompted = standing.prompted;
        if !standing.compacting {
            while self.settle_compaction().is_some() {}
        }
        for block in &mut self.blocks {
            match &mut block.body {
                Body::Visual(visual) if standing.unfinished.contains(&visual.id) => {
                    visual.status = visual::Status::Failed(VISUAL_UNFINISHED.into());
                }
                Body::Tool(tool) if tool.state != ToolState::Running => {}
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
                    let draws = matches!(
                        visual.status,
                        visual::Status::Drawing | visual::Status::Checking
                    );
                    if !draws && (visual.replaced || !replaceable) {
                        continue;
                    }
                    replaceable = visual.status != visual::Status::Shown;
                    Some(&visual.id)
                }
                Body::Compaction(compaction)
                    if compaction.running
                        || compaction.report == Compacted::default()
                            && turn.is_none_or(|turn| turn < at) =>
                {
                    None
                }
                _ => continue,
            };
            open.rows.insert(block.id);
            open.calls.extend(call.cloned());
        }
        // More of its words can still name what the agent thinks of now.
        open.rows.extend(self.latest_reasoning_part);
        let early = self.orphan_results.iter().map(|(call, _)| call);
        let denied = self.denied.iter().filter(|call| !self.draws(call));
        open.early = early.chain(denied).cloned().collect();
        let held = self.pending_next_steps.iter();
        open.calls.extend(held.map(|steps| steps.call.clone()));
        open
    }

    /// The thought that more thinking goes on.
    pub(crate) fn thinking(&self) -> Option<BlockId> {
        let last = self.blocks.last().filter(|_| self.thinking_open)?;
        matches!(last.body, Body::Thinking(_)).then_some(last.id)
    }

    /// Whether call `id` has left its row here, or its next steps.
    pub(crate) fn holds(&self, id: &str) -> bool {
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
                    // What says when a prompt was sent comes after it.
                    && !matches!(self.blocks.last(), Some(Block { body: Body::Prompt(_), .. }))
            }
            _ => false,
        }
    }

    /// Take the next phase for a new one: it is known to change a row here.
    pub(crate) fn forget_phase(&mut self) {
        self.progress.phase = None;
    }

    /// The held rows that changed since last asked.
    pub(crate) fn landed(&mut self) -> BTreeSet<BlockId> {
        std::mem::take(&mut self.landed)
    }

    /// Drop every Block, for a rebuild to draw those still open.
    pub(crate) fn shed(&mut self) {
        self.blocks.clear();
        self.hidden = 0;
    }

    /// Show nothing from here on, whatever is folded.
    pub(crate) fn hide_all(&mut self) {
        self.unseen = true;
        self.hidden = self.blocks.len();
        self.advance_revision();
    }
}

fn unfinished(visual: &visual::Visual) -> bool {
    matches!(&visual.status, visual::Status::Failed(why) if why == VISUAL_UNFINISHED)
}

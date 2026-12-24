//! A passage of a Thread's log drawn in place of its live transcript: how a
//! message the transcript no longer draws is read where it stood (ADR
//! 0060). The Blocks it holds are its own (`Block::apart`), so nothing done
//! to one is taken for the Thread's.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use ferrite_core::activity::{Activity, ActivityInput, Subject};
use ferrite_core::protocol::{incoming, WireInput, WireRecord};
use ferrite_core::search;
use ferrite_core::transcript::{Block, BlockId, Body};
use ferrite_core::ThreadId;
use gpui::SharedString;

use crate::transcript::{Earlier, TranscriptPresentation, TranscriptTail};

pub struct Passage {
    /// Where the message it was read for is in `blocks`.
    message: Range<usize>,
    /// Its one page: the same as long as it is drawn.
    pub blocks: Arc<[Block]>,
    namespace: SharedString,
    earlier: bool,
    later: bool,
}

/// Main's Blocks as `records` replay.
fn replayed(records: &[WireRecord]) -> Vec<Block> {
    let mut activity = Activity::default();
    let at = ferrite_core::clock::instant();
    let inputs = records.iter().filter_map(|record| incoming(&WireInput::Replay(record.clone()), 0, at));
    // Nothing runs in the past, and its code is coloured at once.
    for input in inputs.chain([ActivityInput::disconnect(), ActivityInput::DrainHighlights]) {
        activity.apply(input);
    }
    let main = activity.view().subject(&Subject::Main).map(|main| main.transcript().blocks().to_vec());
    main.unwrap_or_default()
}

/// The id of the prompt each of `blocks` answers, or is.
fn turn_of(blocks: &[Block], at: usize) -> Option<&str> {
    let prompt = blocks[..=at].iter().rev().find(|block| matches!(block.body, Body::Prompt(_)))?;
    prompt.prompt_id.as_deref()
}

/// Those of a message's Blocks that say it: what was thought or done before
/// the next message is logged after it, and was not searched.
fn said(message: &[Block]) -> Vec<BlockId> {
    let says = |block: &&Block| matches!(block.body, Body::Prompt(_)) || block.markdown.is_some();
    message.iter().filter(says).map(|block| block.id).collect()
}

impl Passage {
    /// `read` round the message at `at` in `thread`'s log; `None` when a
    /// transcript draws nothing of that message.
    pub fn of(thread: ThreadId, at: u64, read: search::Passage) -> Option<Self> {
        let blocks: Arc<[Block]> = replayed(&read.records).into_iter().map(Block::apart).collect();
        let before = |records: Range<usize>| Some(replayed(read.records.get(records)?).len().min(blocks.len()));
        let message = before(0..read.message.start)?..before(0..read.message.end)?;
        if message.is_empty() {
            return None;
        }
        Some(Self {
            message,
            blocks,
            namespace: format!("{}-passage-{at}", thread.get()).into(),
            earlier: read.earlier,
            later: read.later,
        })
    }

    /// The message's Blocks here.
    pub fn message(&self) -> Vec<BlockId> {
        said(&self.blocks[self.message.clone()])
    }

    /// The message's Blocks in the Thread's own `live` rows, when it is
    /// there and nothing else there can be taken for it.
    pub fn in_live(&self, live: &[Block]) -> Option<Vec<BlockId>> {
        let own = self.message.start;
        let turn = turn_of(&self.blocks, own);
        let mut same = live.iter().enumerate().filter(|(at, block)| {
            block.body == self.blocks[own].body && (turn.is_none() || turn_of(live, *at) == turn)
        });
        let (at, _) = same.next()?;
        same.next().is_none().then(|| said(&live[at..live.len().min(at + self.message.len())]))
    }

    /// Its last row: that the Thread goes on, over a `decision` that waits
    /// on the operator all the same.
    fn tail(&self, decision: Option<TranscriptTail>) -> Option<TranscriptTail> {
        if !self.later && decision.is_none() {
            return None;
        }
        let later = self.later;
        Some(TranscriptTail {
            key: decision.as_ref().map_or(0, |decision| decision.key.rotate_left(1)),
            render: Rc::new(move |window, cx| {
                let decision = decision.as_ref().map(|decision| (decision.render)(window, cx));
                crate::transcript::divider::passage_end(later, decision)
            }),
        })
    }

    /// `presentation` of the Thread's live rows, as this passage's: what
    /// tells of the live end, or acts on a live Block, is left out.
    pub fn present<'a>(&self, presentation: TranscriptPresentation<'a>) -> TranscriptPresentation<'a> {
        TranscriptPresentation {
            namespace: self.namespace.clone(),
            content_revision: (0, 0, 0),
            signal_status: None,
            working: None,
            unread: Vec::new(),
            tail: self.tail(presentation.tail.filter(|_| presentation.pending_call.is_some())),
            rewind: None,
            earlier: self.earlier.then_some(Earlier { copyable: true, unread: false, latest: false }),
            parent: presentation.parent.filter(|_| !self.earlier),
            queued: 0,
            passage: true,
            ..presentation
        }
    }
}

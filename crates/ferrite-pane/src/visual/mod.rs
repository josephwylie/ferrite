//! A Visual row: an agent's interactive HTML (a chart, a mock, a diagram)
//! drawn inline in the transcript (ADR 0013) by the embedded browser
//! (`ferrite_web`).
//!
//! - [`Shelf`]: one per transcript. It draws a Visual row ([`Shelf::row`]),
//!   keeps each visual's live page near the screen and lets the far ones go
//!   ([`Shelf::reach`]), and forgets visuals that left the transcript.
//! - [`collect_text`]: a Visual row's selectable text.
//!
//! Inside: the row's look ([`card`]).

mod card;
mod shelf;

pub(crate) use card::collect_text;
pub(crate) use ferrite_core::visual::{Status as VisualStatus, Visual};
pub(crate) use shelf::Shelf;

use ferrite_core::transcript::{Block, Body};

/// The visual a block holds, if it is one.
pub(crate) fn visual_of(block: &Block) -> Option<&Visual> {
    match &block.body {
        Body::Visual(visual) => Some(visual),
        _ => None,
    }
}

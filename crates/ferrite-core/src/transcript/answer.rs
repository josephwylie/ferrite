//! The answer a turn ended on, among the rows around it.

use std::ops::Range;

use super::{Block, Body};

/// The answer the latest turn ended on, whole: the Markdown sections after
/// its last work, prompt or page (`final_answer`), joined as the Pane joins
/// a run; `None` when the turn ended on no answer.
pub fn final_reply(blocks: &[Block]) -> Option<String> {
    let answer = blocks[final_answer(blocks)?].iter();
    join_sections(answer.filter_map(|block| block.markdown.as_deref()))
}

/// The Markdown `sections` of an answer as the Pane joins them.
pub(crate) fn join_sections<'a>(sections: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut reply = String::new();
    for markdown in sections {
        if !reply.is_empty() && !reply.ends_with('\n') {
            reply.push_str("\n\n");
        }
        reply.push_str(markdown);
    }
    (!reply.is_empty()).then_some(reply)
}

/// What a row is to the answer a turn ends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum InAnswer {
    Section,
    /// It is read across, neither the answer's words nor work that ends it: a
    /// thought, a call that draws no row (`ToolBlock::draws_row`), and the
    /// turn's next-steps box, which stands under the answer and never splits
    /// it.
    Across,
    /// It may trail an answer, and is no part of one.
    Trails,
    /// It is a call that draws a row, a prompt or a page.
    Ends,
}

impl InAnswer {
    pub fn of(block: &Block) -> Self {
        match &block.body {
            _ if block.markdown.is_some() => Self::Section,
            Body::Thinking(_) | Body::NextSteps(_) => Self::Across,
            Body::Tool(tool) if !tool.draws_row() => Self::Across,
            Body::TurnEnd(_) | Body::Meta(_) | Body::Notice(_) | Body::Compaction(_) => {
                Self::Trails
            }
            _ => Self::Ends,
        }
    }
}

/// The blocks of the answer the latest turn ended on (`answer_run`). What
/// trails it (the turn's footer, a notice, a compaction, and what an answer
/// reads across) is passed over; `None` when the turn ended on work.
pub fn final_answer(blocks: &[Block]) -> Option<Range<usize>> {
    let trails = |block| matches!(InAnswer::of(block), InAnswer::Across | InAnswer::Trails);
    let last = blocks.iter().rposition(|block| !trails(block))?;
    let answers = InAnswer::of(&blocks[last]) == InAnswer::Section;
    answers.then(|| answer_run(blocks, last))
}

/// The answer whose last section is `blocks[last]`, as the blocks it spans:
/// back from it across its sections and what it reads across, up to the
/// first block that is neither.
pub fn answer_run(blocks: &[impl std::borrow::Borrow<Block>], last: usize) -> Range<usize> {
    let start = blocks[..last]
        .iter()
        .rposition(|block| matches!(InAnswer::of(block.borrow()), InAnswer::Trails | InAnswer::Ends))
        .map_or(0, |at| at + 1);
    start..last + 1
}

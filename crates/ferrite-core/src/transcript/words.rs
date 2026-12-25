//! What a row says, for a find that draws none of it: every text its Pane
//! draws once all that folds it is open, in the order it draws them.

use std::borrow::Cow;

use super::{tools, Block, Body, ToolBlock, ToolState};
use crate::visual;

impl Block {
    /// Each text of it, whole. Two texts are never read as one.
    pub fn words(&self) -> Vec<Cow<'_, str>> {
        match &self.body {
            Body::Paragraph { spans } | Body::Heading { spans, .. } | Body::Bullet { spans } => {
                match &spans[..] {
                    [span] => vec![span.text.as_str().into()],
                    spans => vec![spans.iter().map(|span| span.text.as_str()).collect::<String>().into()],
                }
            }
            Body::Code { source, .. } => vec![source.as_str().into()],
            Body::Prompt(text) => match &self.wake {
                Some(wake) => vec![wake.summary.as_str().into(), text.as_str().into()],
                None => {
                    let (_, words) = crate::replies::split(text);
                    let (words, ..) = crate::browser_annotations::split(words.to_owned());
                    vec![words.into()]
                }
            },
            Body::Thinking(text) | Body::Notice(text) | Body::Meta(text) => vec![text.as_str().into()],
            Body::TurnEnd(end) => vec![end.text().into()],
            Body::Tool(tool) => tool.words(),
            Body::Visual(visual) => {
                let failure = match &visual.status {
                    visual::Status::Failed(why) => Some(why.as_str().into()),
                    _ => None,
                };
                let caption = visual.caption.as_deref().map(Cow::from);
                [Some(visual.title.as_str().into()), caption, failure].into_iter().flatten().collect()
            }
            // Marks between what is said.
            Body::Compaction(_) | Body::NextSteps(_) => Vec::new(),
        }
    }
}

impl ToolBlock {
    fn words(&self) -> Vec<Cow<'_, str>> {
        let mut words = vec![self.argument()];
        if tools::is_command_run(&self.name) {
            words.push(crate::shell::unwrap_shell(&self.summary));
        }
        match (&self.output, &self.state) {
            (Some(output), _) => words.push(output.text.as_str().into()),
            (None, ToolState::Failed(why)) => words.push(why.as_str().into()),
            _ => {}
        }
        words.extend(self.structured_preview.iter().map(|output| Cow::from(&output.text)));
        let lines = self.diffs.iter().flat_map(|diff| &diff.hunks).flat_map(|hunk| &hunk.lines);
        let changed = lines.filter_map(|line| line.strip_prefix(['+', '-']));
        words.extend(changed.map(Cow::from));
        words
    }
}

//! What is asked of a Subject's whole history, however few of its rows are
//! here: of a row that was let go of its `Gist` stays.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use super::{SubjectState, SubjectView, ToolTiming};
use crate::docview::{Changed, Tallied};
use crate::thread_log::page::Place;
use crate::transcript::{
    join_sections, Block, BlockId, Body, Gist, HandedBack, InAnswer, Row, Transcript,
};

/// What the rows a Subject let go of still say.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Gone {
    /// In row order, and none of a row that is here.
    gists: Vec<Gist>,
    closing: Closing,
    /// The files they changed, once asked for: a digest asks as often as the
    /// Thread speaks, and they change when a page does.
    #[serde(skip)]
    changed: OnceLock<Tallied>,
}

/// What closes a run of rows. They may be told in any order, and a row more
/// than once.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Closing {
    /// The last row that ended whatever was said before it.
    after: Option<BlockId>,
    /// The rows since, in their order.
    rows: Vec<Closes>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Closes {
    row: BlockId,
    /// The item it is of, which may yet be taken back.
    item: Option<String>,
    /// What it says, if it is prose.
    text: Option<String>,
    /// Whether it stands under what was said, which goes on across it: the
    /// foot of a turn, or its next steps.
    foot: bool,
    markdown: Option<String>,
    is: InAnswer,
}

impl Closing {
    /// `row`, of `item`, is one of them.
    fn hear(&mut self, row: &Block, item: Option<String>) {
        let text = match &row.body {
            Body::Paragraph { spans } | Body::Heading { spans, .. } | Body::Bullet { spans } => {
                Some(spans.iter().map(|span| span.text.as_str()).collect())
            }
            _ => None,
        };
        let is = InAnswer::of(row);
        if is == InAnswer::Ends && text.is_none() {
            return self.end(row.id);
        }
        self.close(Closes {
            row: row.id,
            item,
            text,
            foot: matches!(row.body, Body::TurnEnd(_) | Body::Meta(_) | Body::NextSteps(_)),
            markdown: row.markdown.clone(),
            is,
        });
    }

    fn close(&mut self, closes: Closes) {
        if self.after >= Some(closes.row) {
            return;
        }
        match self.rows.binary_search_by_key(&closes.row, |it| it.row) {
            Ok(at) => self.rows[at] = closes,
            Err(at) => self.rows.insert(at, closes),
        }
    }

    fn end(&mut self, row: BlockId) {
        self.after = self.after.max(Some(row));
        self.rows.retain(|it| it.row > row);
    }

    fn join(&mut self, other: Self) {
        for closes in other.rows {
            self.close(closes);
        }
        if let Some(row) = other.after {
            self.end(row);
        }
    }

    /// Those of them before `start`.
    fn before(mut self, start: Place) -> Self {
        if self.after.is_some_and(|row| row.line() >= start) {
            return Self::default();
        }
        self.rows.retain(|it| it.row.line() < start);
        self
    }

    /// The prose they end on.
    fn words(&self) -> Option<String> {
        let rows = self.rows.iter().rev().filter(|it| !it.foot);
        let mut said: Vec<_> = rows.map_while(|it| it.text.as_deref()).collect();
        said.reverse();
        let words = said.join("\n");
        (!words.trim().is_empty()).then_some(words)
    }

    /// The answer they end on, as `transcript::final_reply` has it.
    fn reply(&self) -> Option<String> {
        use InAnswer::*;
        let mut rows = self.rows.iter().rev();
        let rows = rows.by_ref().skip_while(|it| matches!(it.is, Across | Trails));
        let mut answer: Vec<_> = rows.take_while(|it| matches!(it.is, Section | Across)).collect();
        answer.reverse();
        join_sections(answer.into_iter().filter_map(|it| it.markdown.as_deref()))
    }
}

impl Gone {
    fn find(&self, row: BlockId) -> Result<usize, usize> {
        self.gists.binary_search_by_key(&row, Gist::row)
    }

    fn take(&mut self, rows: &[Block], timings: &HashMap<String, ToolTiming>) {
        self.changed.take();
        for gist in rows.iter().filter_map(|row| Gist::of(row, timings)) {
            match self.find(gist.row()) {
                Ok(at) => self.gists[at] = gist,
                Err(at) => self.gists.insert(at, gist),
            }
        }
    }

    /// `rows` are here, and so is how long the calls among them ran.
    pub(super) fn has_back(&mut self, rows: &[Block], timings: &mut HashMap<String, ToolTiming>) {
        for row in rows {
            let Ok(at) = self.find(row.id) else {
                continue;
            };
            self.changed.take();
            let gist = self.gists.remove(at);
            if let Some(HandedBack { call, took: Some(took), .. }) = gist.handed_back() {
                timings.entry(call.clone()).or_insert(ToolTiming::Done(*took));
            }
        }
    }

    pub(super) fn sent(&self, prompt: &str) -> bool {
        let mut rows = self.gists.iter().map(Row::Gone);
        rows.any(|row| row.prompt_id() == Some(prompt))
    }

    fn changed(&self) -> &Tallied {
        self.changed.get_or_init(|| {
            let mut changed = Changed::default();
            changed.hear(self.gists.iter().map(Row::Gone));
            changed.tallied()
        })
    }

    /// A rewind to before `prompt` is about to cut `held`. One that is not
    /// there takes all of it, so what it has from before `prompt` stays here.
    pub(super) fn rewind(
        &mut self,
        prompt: &str,
        held: &Transcript,
        timings: &HashMap<String, ToolTiming>,
    ) {
        let named = |row: &Row| row.prompt_id() == Some(prompt);
        let cut = self.gists.iter().map(Row::Gone).find(named);
        if let Some(cut) = cut.map(|row| row.id()) {
            self.take(held.unseen(), timings);
            self.changed.take();
            let stays = self.gists.partition_point(|gist| gist.row() < cut);
            self.gists.truncate(stays);
            self.closing = Closing::default();
        } else if !held.rows().any(|row| named(&row)) {
            *self = Self::default();
        }
    }

    /// `items` were taken back.
    pub(super) fn retract(&mut self, items: &[String]) {
        let of = |it: &Closes| it.item.as_ref().is_some_and(|item| items.contains(item));
        self.closing.rows.retain(|it| !of(it));
    }

    /// Two names are one Subject, and `other` is what the rows of one said.
    pub(super) fn join(&mut self, other: Self) {
        self.changed.take();
        self.gists.extend(other.gists);
        self.gists.sort_by_key(Gist::row);
        self.closing.join(other.closing);
    }
}

impl SubjectState {
    /// All its rows are about to be let go of.
    pub(super) fn let_go(&mut self) {
        self.gone.closing = self.closing().into_owned();
        self.gone.take(self.transcript.held(), &self.timings);
    }

    /// What its rows before `start` say, for a page that starts there.
    pub(super) fn gone_before(&self, start: Place) -> Gone {
        let mut gone = self.gone.clone();
        gone.take(self.transcript.held(), &self.timings);
        let before = gone.gists.partition_point(|gist| gist.row().line() < start);
        gone.gists.truncate(before);
        gone.changed.take();
        gone.closing = self.closing().into_owned().before(start);
        gone
    }

    fn rows(&self) -> Vec<Row<'_>> {
        let gone = self.gone.gists.iter().map(Row::Gone);
        let mut rows: Vec<_> = gone.chain(self.transcript.rows()).collect();
        // One from before the rest may be here still.
        if !self.gone.gists.is_empty() {
            rows.sort_by_key(Row::id);
        }
        rows
    }

    /// Read of every Subagent each time a Pane syncs, and few hold rows.
    fn closing(&self) -> Cow<'_, Closing> {
        let mut closing = Cow::Borrowed(&self.gone.closing);
        for row in self.transcript.held() {
            let line = row.id.line().offset();
            let begun = self.records.binary_search_by_key(&line, |it| it.sequence);
            let item = begun.ok().and_then(|at| self.records[at].content_id.clone());
            closing.to_mut().hear(row, item);
        }
        closing
    }
}

/// Where a rewind to before a prompt cuts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindTarget {
    pub prompt: BlockId,
    /// How many prompts the cut takes, that one among them.
    pub dropped: u64,
    /// The id of the last prompt there is.
    pub latest: Option<String>,
}

impl<'a> SubjectView<'a> {
    /// Every row of its history that says something once it is let go of, and
    /// all that are here, oldest first.
    pub fn rows(self) -> Vec<Row<'a>> {
        self.state.rows()
    }

    /// Whether the rows here are all that were ever said.
    pub fn is_whole(self) -> bool {
        self.state.start.as_ref().is_none_or(|start| start.at == 0)
    }

    /// The first and the last row of the turn `row` is in, where that has ended
    /// and is no more than `most` bytes of the log.
    pub(super) fn turn_of(self, row: BlockId, most: u64) -> Option<RangeInclusive<BlockId>> {
        let (gone, here) = (&self.state.gone.gists, self.state.transcript.blocks());
        let [gone_to, here_to] =
            [gone.partition_point(|it| it.row() <= row), here.partition_point(|it| it.id <= row)];
        let above = here[..here_to].iter().rev().map(Row::Here).chain(gone[..gone_to].iter().rev().map(Row::Gone));
        let mut below = gone[gone_to..].iter().map(Row::Gone).chain(here[here_to..].iter().map(Row::Here));
        let near = |it: &Row| it.id().line().offset().abs_diff(row.line().offset()) <= most;

        let last = above.clone().next().filter(|it| it.id() == row && it.ends_turn());
        let end = last.or_else(|| below.find(|it| it.ends_turn() || !near(it))).filter(|it| it.ends_turn())?;
        // Each prompt after the one that opened it is a steer.
        let mut start: Option<Row> = None;
        for it in above.take_while(|it| !it.ends_turn() || it.id() == row) {
            if it.is_prompt() {
                start = Some(it);
            }
            if !near(&start.unwrap_or(it)) {
                return None;
            }
        }
        let start = start?.id();
        let long = end.id().line().offset() - start.line().offset();
        (long <= most).then(|| start..=end.id())
    }

    /// The stamp of the last prompt before `row` that says when it was sent.
    pub fn sent_before(self, row: BlockId) -> Option<&'a str> {
        let SubjectState { gone, transcript, .. } = self.state;
        let (gone, here) = (&gone.gists, transcript.blocks());
        let gone = &gone[..gone.partition_point(|it| it.row() < row)];
        let here = &here[..here.partition_point(|it| it.id < row)];
        let mut above = here.iter().rev().map(Row::Here).chain(gone.iter().rev().map(Row::Gone));
        above.find_map(|it| it.at().filter(|_| it.is_prompt()))
    }

    /// The background work of its whole history that runs no more, each by the
    /// row of its call, oldest first.
    pub fn handed_back(self) -> Vec<(BlockId, HandedBack)> {
        let SubjectState { gone, transcript, timings, .. } = self.state;
        let gone = gone.gists.iter();
        let gone = gone.filter_map(|gist| Some((gist.row(), gist.handed_back()?.clone())));
        let mut work: Vec<_> = gone.chain(transcript.handed_back(timings)).collect();
        // One from before the rest may be here still.
        work.sort_by_key(|(row, _)| *row);
        work
    }

    /// Have `changed` hear of every file its history changed.
    pub(crate) fn changed(self, changed: &mut Changed<'a>) {
        changed.hear_tally(self.state.gone.changed());
        changed.hear(self.state.transcript.rows());
    }

    /// What a Thread with no title is called: its first prompt, shortened.
    pub fn prompt_title(self) -> Option<String> {
        // No prompt that is here comes before one let go of.
        let gone = self.state.gone.gists.iter().map(Row::Gone);
        let mut rows = gone.chain(self.state.transcript.rows());
        rows.find_map(Row::title)
    }

    /// The prose that closes its history: its answer, after whatever it ran.
    pub fn last_words(self) -> Option<String> {
        self.state.closing().words()
    }

    /// The answer its latest turn ended on, whole
    /// (`transcript::final_reply`).
    pub fn reply(self) -> Option<String> {
        self.state.closing().reply()
    }

    /// The first prompt sent under `id`: an older log's echo of it shares the
    /// id (`Transcript::truncate_from`).
    pub fn rewind_target(self, id: &str) -> Option<RewindTarget> {
        let rows = self.rows();
        let prompts: Vec<_> = rows.iter().filter(|row| row.is_prompt()).collect();
        let named = |row: &&Row| row.prompt_id() == Some(id);
        let at = prompts.iter().position(named)?;
        Some(RewindTarget {
            prompt: prompts[at].id(),
            dropped: (prompts.len() - at) as u64,
            latest: prompts.last()?.prompt_id().map(str::to_owned),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Activity, ActivityInput};
    use crate::transcript::Input;
    use crate::wake::{Outcome, Source, Wake};

    fn prompt(activity: &mut Activity, text: &str, id: &str) {
        activity.apply(ActivityInput::Replay(Input::Prompt(text.into())));
        activity.apply(ActivityInput::Replay(Input::PromptObservation {
            sent_at: "12:48 pm".into(),
            prompt_id: Some(id.into()),
        }));
    }

    fn cut(activity: &Activity, id: &str) -> (String, u64, Option<String>) {
        let main = activity.view().main();
        let target = main.rewind_target(id).unwrap();
        let sent = main.transcript().prompt(target.prompt).unwrap();
        (sent.to_string(), target.dropped, target.latest)
    }

    /// An older log's echo of a prompt shares its id and lost its skill's
    /// `/name`: the rewind names the prompt as sent, and takes both.
    #[test]
    fn a_rewind_names_the_prompt_as_sent_over_its_old_echo() {
        let mut activity = Activity::default();
        prompt(&mut activity, "earlier", "p0");
        prompt(&mut activity, "/skill-x just a test", "p1");
        prompt(&mut activity, "just a test", "p1");
        let expected = ("/skill-x just a test".into(), 2, Some("p1".into()));
        assert_eq!(cut(&activity, "p1"), expected);
    }

    /// A wake is a prompt a rewind takes, and the latest is named by its own
    /// id.
    #[test]
    fn a_rewind_takes_the_wakes_and_prompts_after_its_own() {
        let mut activity = Activity::default();
        prompt(&mut activity, "first", "p0");
        prompt(&mut activity, "second", "p1");
        activity.apply(ActivityInput::Replay(Input::Wake(Wake {
            text: "the checks failed".into(),
            outcome: Outcome::Failed,
            summary: "#426: checks failed".into(),
            source: Source::PrWatch,
        })));
        prompt(&mut activity, "third", "p2");
        assert_eq!(cut(&activity, "p1"), ("second".into(), 3, Some("p2".into())));
        assert_eq!(cut(&activity, "p2"), ("third".into(), 1, Some("p2".into())));
    }
}

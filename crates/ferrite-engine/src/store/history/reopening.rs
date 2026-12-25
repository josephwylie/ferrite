//! What the Server needs of a whole log to go on with its Thread, read off
//! its index and the few lines that hold the words.

use std::io;

use ferrite_core::activity::{Reader, RewindTarget, Subject};
use ferrite_core::thread_log::page::Place;
use ferrite_core::thread_log::{HeldPrompt, LogRecord, Record};
use ferrite_core::transcript::{Block, TurnResult};

use super::{LogPages, Run, Unread, END};
use crate::store::resumption::{Exchanges, Handover, ResumePoint, Switch};

/// How a Thread that opens goes on with its provider.
pub struct Reopening {
    /// The provider's conversation the next Session resumes.
    pub resume: Option<String>,
    /// Where in it, when not at its end.
    pub resume_at: Option<ResumePoint>,
    /// The switch whose carry never went out.
    pub owed: Option<Handover>,
    /// Every prompt of the operator's since the last reset, for recall.
    pub prompts: Vec<String>,
    /// Whether one was ever sent.
    pub prompted: bool,
    /// The prompts no agent is known to have read, the first held first.
    pub held: Vec<HeldPrompt>,
    /// The ids its prompts were sent under.
    pub sent: Vec<String>,
}

impl LogPages {
    /// Of all its log, which nothing goes on writing until the Thread opens.
    pub fn reopening(&mut self) -> Result<Reopening, Unread> {
        self.sure(Self::make_reopening)
    }

    fn make_reopening(&mut self) -> Result<Reopening, Unread> {
        self.read_on(END)?;
        let resumption = &self.index.resumption;
        Ok(Reopening {
            resume: resumption.session().map(str::to_owned),
            resume_at: resumption.point().cloned(),
            owed: resumption.owed().map(|owed| self.carry(owed)).transpose()?,
            prompts: self.prompts()?,
            prompted: resumption.prompted,
            held: self.held_prompts()?,
            sent: resumption.sent.clone(),
        })
    }

    fn held_prompts(&self) -> io::Result<Vec<HeldPrompt>> {
        let read = |line| -> io::Result<Record> {
            let mut lines = self.index.log.lines(&[line])?;
            Ok(lines.remove(0).record.into())
        };
        Ok(self.index.resumption.held.try_map(read)?.prompts())
    }

    /// Where a rewind to before the prompt sent under `id` cuts, and the words
    /// of that prompt, in the log before `end` (`answer`).
    pub fn rewind_target(
        &mut self,
        id: &str,
        end: Place,
    ) -> Result<Option<(RewindTarget, String)>, Unread> {
        self.sure(|pages| {
            pages.read_to(end)?;
            let main = pages.index.pass.view().main();
            let Some(target) = main.rewind_target(id) else {
                return Ok(None);
            };
            let sent = pages.lines_at([target.prompt.line()])?.pop();
            Ok(sent.and_then(|sent| match sent.into() {
                Record::Prompt { text, .. } | Record::Wake { text, .. } => Some((target, text)),
                _ => None,
            }))
        })
    }

    /// How its latest turn ended, and the answer it ended on.
    pub fn turn_result(&mut self) -> Result<TurnResult, Unread> {
        let reader = Reader::open(self.opening(None)?);
        let main = reader.view().main();
        Ok(TurnResult {
            outcome: main.transcript().turn_result().outcome,
            reply: main.reply(),
        })
    }

    /// Main's last rows as the log before `end` has them: as few pages of them
    /// as are `enough`, or all there are.
    pub fn last_rows(
        &mut self,
        end: Place,
        mut enough: impl FnMut(&[Block]) -> bool,
    ) -> Result<Vec<Block>, Unread> {
        self.sure(|pages| {
            pages.read_to(end)?;
            let main = &pages.index.tracks.main;
            let (mut rows, mut before) = (Vec::new(), main.pieces.len());
            while before > 0 && !enough(&rows) {
                let start = pages.start_of(main, before);
                let page = pages.page(&Subject::Main, main, start..before)?;
                rows.splice(0..0, page.rows().0);
                before = start;
            }
            Ok(rows)
        })
    }

    fn prompts(&self) -> io::Result<Vec<String>> {
        let rows = self.index.pass.view().main().rows();
        let sent = rows.iter().filter(|row| row.is_prompt());
        let lines = self.lines_at(sent.map(|row| row.id().line()))?;
        let prompts = lines.into_iter().filter_map(|line| match line.into() {
            Record::Prompt { text, .. } => Some(text),
            _ => None,
        });
        Ok(prompts.collect())
    }

    /// What the next prompt carries over the switch `owed`: all that Main
    /// said before it.
    fn carry(&self, owed: Switch) -> io::Result<Handover> {
        let mut exchanges = Exchanges::default();
        for piece in &self.index.tracks.main.pieces {
            let lines = piece.lines.iter().copied();
            let spoken = lines.filter(|line| line.spoken && line.at < owed.at.offset());
            for line in self.index.log.lines(&spoken.collect::<Vec<_>>())? {
                exchanges.observe(line.record.as_ref());
            }
        }
        Ok(Handover {
            from: owed.from,
            exchanges: exchanges.finish(),
            delivered: false,
        })
    }

    /// Main's lines at `places`, in order.
    fn lines_at(&self, places: impl IntoIterator<Item = Place>) -> io::Result<Vec<LogRecord>> {
        let main = &self.index.tracks.main;
        let places = places.into_iter();
        let runs: Vec<Run> = places.filter_map(|at| main.line_at(at)).collect();
        let lines = self.index.log.lines(&runs)?;
        Ok(lines.into_iter().map(|line| line.record).collect())
    }
}

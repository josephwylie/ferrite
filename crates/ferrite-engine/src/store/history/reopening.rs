//! What the Server needs of a whole log to go on with its Thread, read off
//! its index and the few lines that hold the words.

use std::io;

use ferrite_core::activity::RewindTarget;
use ferrite_core::thread_log::page::Place;
use ferrite_core::thread_log::{LogRecord, Record};

use super::{LogPages, Run, END};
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
}

impl LogPages {
    /// Of all its log, which nothing goes on writing until the Thread opens.
    pub fn reopening(&mut self) -> io::Result<Reopening> {
        self.read_on(END)?;
        let resumption = &self.index.resumption;
        Ok(Reopening {
            resume: resumption.session().map(str::to_owned),
            resume_at: resumption.point().cloned(),
            owed: resumption.owed().map(|owed| self.carry(owed)).transpose()?,
            prompts: self.prompts()?,
            prompted: resumption.prompted,
        })
    }

    /// Where a rewind to before the prompt sent under `id` cuts, and the words
    /// of that prompt, in the log before `end` (`answer`).
    pub fn rewind_target(
        &mut self,
        id: &str,
        end: Place,
    ) -> io::Result<Option<(RewindTarget, String)>> {
        self.read_on(end)?;
        let main = self.index.pass.view().main();
        let Some(target) = main.rewind_target(id) else {
            return Ok(None);
        };
        let sent = self.lines_at([target.prompt.line()])?.pop();
        Ok(sent.and_then(|sent| match sent.into() {
            Record::Prompt { text } | Record::Wake { text, .. } => Some((target, text)),
            _ => None,
        }))
    }

    fn prompts(&self) -> io::Result<Vec<String>> {
        let rows = self.index.pass.view().main().rows();
        let sent = rows.iter().filter(|row| row.is_prompt());
        let lines = self.lines_at(sent.map(|row| row.id().line()))?;
        let prompts = lines.into_iter().filter_map(|line| match line.into() {
            Record::Prompt { text } => Some(text),
            _ => None,
        });
        Ok(prompts.collect())
    }

    /// What the next prompt carries over the switch `owed`: all that Main
    /// said before it.
    fn carry(&self, owed: Switch) -> io::Result<Handover> {
        let mut exchanges = Exchanges::default();
        for piece in &self.index.tracks.main.pieces {
            let end = piece
                .lines
                .partition_point(|line| line.at < owed.at.offset());
            for line in self.index.log.lines(&piece.lines[..end])? {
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

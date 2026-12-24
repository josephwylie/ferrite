//! What is asked of a whole Thread and shows on no row, read off its pages
//! and its index, against one replay of all of its log.

use std::io::{self, Read};

use ferrite_core::activity::{Activity, ActivityView, Subject};
use ferrite_core::digest::Digest;
use ferrite_core::header::LoadError;
use ferrite_core::thread_log::page::Place;
use ferrite_core::ThreadId;

use super::{subjects, who, Report};
use crate::store::history::{LogPages, END};

/// `view` as every window reads it, showing `subject` in its place.
fn digest(view: ActivityView, subject: &Subject, boot: std::time::Instant) -> Digest {
    let mut digest = Digest::of(ThreadId::new(0), view, Some(subject), boot);
    // Only a test holds the clock still.
    if !cfg!(test) {
        digest.turn_started_ms = digest.turn_started_ms.map(|_| 0);
    }
    digest
}

impl Report {
    /// The digest `view` makes, whichever Subject shows, and what each said
    /// last, against what `whole` makes of them.
    pub(in crate::store::history) fn facts(
        &mut self,
        whole: &Activity,
        view: ActivityView,
    ) {
        let boot = ferrite_core::clock::instant();
        for subject in subjects(whole.view()) {
            let [all, paged] = [whole.view(), view].map(|view| digest(view, &subject, boot));
            if all != paged {
                self.differ(format!("{}: the digest", who(&subject)), all, paged);
            }
            let [all, paged] = [whole.view(), view].map(|view| {
                let subject = view.subject(&subject);
                subject.map(|subject| (subject.last_words(), subject.reply()))
            });
            if all != paged {
                self.differ(format!("{}: its last words", who(&subject)), all, paged);
            }
            let [all, paged] = [whole.view(), view].map(|view| {
                let work = view.subject(&subject).into_iter().flat_map(|subject| subject.handed_back());
                work.map(|(_, work)| work).collect::<Vec<_>>()
            });
            if all != paged {
                self.differ(format!("{}: its background work", who(&subject)), all, paged);
            }
        }
        for prompt in prompt_ids(whole).iter().map(|id| &id[..]).chain(["none"]) {
            // Two folds that count rows and name them agree on all but names.
            let [all, paged] = [whole.view(), view].map(|view| {
                let target = view.main().rewind_target(prompt)?;
                Some((target.dropped, target.latest))
            });
            if all != paged {
                self.differ("where a rewind cuts".into(), all, paged);
            }
        }
    }
}

fn prompt_ids(whole: &Activity) -> Vec<String> {
    let rows = whole.view().main().rows();
    let ids = rows.iter().filter_map(|row| row.prompt_id());
    ids.map(str::to_owned).collect()
}

impl LogPages {
    /// What a reopen takes from the log, and the words of each prompt a rewind
    /// can name, against what all its records say.
    pub(in crate::store::history) fn check_reopening(
        &mut self,
        whole: &Activity,
        report: &mut Report,
    ) -> Result<(), LoadError> {
        let read = self.reopening()?;
        let snapshot = crate::store::parse(ThreadId::new(0), &self.bytes()?)?.snapshot;
        let owes = |handover: crate::store::Handover| (handover.from, handover.exchanges);
        let owed = snapshot.last_handover().filter(|last| !last.delivered);
        let all = [
            format!("{:?}", snapshot.resume_target()),
            format!("{:?}", snapshot.resume_at()),
            format!("{:?}", owed.map(owes)),
            format!("{:?}", snapshot.prompt_texts()),
            format!("{:?}", snapshot.prompted()),
            format!("{:?}", snapshot.held_prompts()),
            format!("{:?}", snapshot.prompt_ids()),
        ];
        let paged = [
            format!("{:?}", read.resume.as_deref()),
            format!("{:?}", read.resume_at),
            format!("{:?}", read.owed.map(owes)),
            format!("{:?}", read.prompts),
            format!("{:?}", read.prompted),
            format!("{:?}", read.held),
            format!("{:?}", read.sent),
        ];
        let names = [
            "the conversation to resume",
            "where to resume it",
            "the switch it owes",
            "the prompts to recall",
            "whether it was prompted",
            "the prompts it holds",
            "the ids it was prompted by",
        ];
        for ((what, all), paged) in names.into_iter().zip(all).zip(paged) {
            if all != paged {
                report.differ(what.into(), all, paged);
            }
        }
        let main = whole.view().main();
        for id in prompt_ids(whole) {
            let all = main.rewind_target(&id).map(|target| {
                let words = main.transcript().prompt(target.prompt);
                (words.unwrap_or_default().to_owned(), target)
            });
            let paged = self.rewind_target(&id, END)?;
            let paged = paged.map(|(target, words)| (words, target));
            if all != paged {
                report.differ("what a rewind goes back to".into(), all, paged);
            }
        }
        Ok(())
    }

    /// The log as far as it was read.
    fn bytes(&self) -> io::Result<Vec<u8>> {
        let mut bytes = self.index.log.header()?;
        let lines = self.index.log.lines_from(Place::FIRST.offset())?;
        lines.take(self.end - Place::FIRST.offset()).read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

//! What the log was told of the prompts the queue holds. A prompt goes to no
//! agent before a sync has its line (`saved`), and has it that the prompt
//! goes to that agent (`handed`).
use super::*;
use crate::store::{Receipt, Saved, ThreadWriter};
use std::io;

/// The log's side of the queue: what it says of each prompt, and which lines
/// the disk does not have yet.
#[derive(Clone, Default)]
pub(super) struct Lines {
    /// The prompts the log holds, or will once it is written, and where it
    /// says each is.
    said: IndexMap<String, Went>,
    saving: IndexMap<String, Saving>,
    /// Since when the prompts that wait for the Session could go to it, but
    /// for a disk that refuses the log.
    refused_since: Option<Instant>,
}

/// A held prompt's line on its way to the disk.
#[derive(Clone)]
struct Saving {
    receipt: Receipt,
    since: Instant,
    line: Line,
}

/// What a line on its way to the disk says, and so what stands if the disk
/// refuses it.
#[derive(Clone)]
enum Line {
    /// The prompt whoever sent it still has: refused, it is theirs.
    Accepted,
    /// A prompt in place of these, which the log then still holds.
    Replaces(Vec<(String, Went)>),
    /// Whom the prompt goes to. The log last said this.
    Handed(Went),
}

/// How the lines that were on their way ended (`Queue::settle`).
#[derive(Default)]
pub(in super::super) struct Settled {
    /// One is over, so what it held up can go on.
    pub moved: bool,
    /// The prompts whoever sent them keeps, and why each was refused.
    pub refused: Vec<(String, String)>,
}

impl Lines {
    /// The log holds prompt `id`, which `went` there.
    pub fn are(&mut self, id: &str, went: Went) {
        self.said.insert(id.into(), went);
    }

    /// The `prompt` line of `id` follows, which ends its holding.
    pub fn closed(&mut self, id: &str) {
        self.said.shift_remove(id);
    }

    /// The disk refused `line` of prompt `id`: what stood before it stands.
    fn refused(&mut self, id: &str, line: &Line) {
        match line {
            Line::Accepted => self.closed(id),
            Line::Replaces(replaced) => {
                self.closed(id);
                self.said.extend(replaced.iter().cloned());
            }
            Line::Handed(before) => self.are(id, before.clone()),
        }
    }

    fn save(&mut self, id: String, receipt: Receipt, line: Line) {
        let since = ferrite_core::clock::instant();
        self.saving.insert(id, Saving { receipt, since, line });
    }

    /// Whether it says that prompt `id` goes to `to`.
    fn name(&self, id: &str, to: &Handed) -> bool {
        matches!(self.said.get(id), Some(Went::To(said)) if names(said, to))
    }
}

impl Queue {
    /// Hold `held`, which whoever sent it still has: until the receipt is
    /// settled it is not theirs to let go of, and refused, it is gone here.
    /// `to` is whom it goes to as soon as the disk has it.
    pub fn accept(&mut self, held: Held, until: Until, to: Option<Handed>, writer: &mut ThreadWriter) -> io::Result<()> {
        self.log(writer);
        let receipt = writer.hold_prompt(&held.id, &held.text, Vec::new(), to.clone())?;
        self.lines.are(&held.id, to.map_or(Went::Nowhere, Went::To));
        self.lines.save(held.id.clone(), receipt, Line::Accepted);
        self.insert(held, Stage::Waits(until));
        Ok(())
    }

    /// Tell the log what it holds that the log does not, and what it no
    /// longer does. One line takes the place of what it replaces, so no
    /// crash finds a prompt and those it was joined from both held, or none.
    /// Tried again once the disk takes writes, if it refuses them now.
    pub fn log(&mut self, writer: &mut ThreadWriter) {
        let owes = |id: &String, stage: &Stage| {
            let holds = !matches!(self.lines.said.get(id), None | Some(Went::BackFrom(_)));
            !holds && !matches!(stage, Stage::Foreign { .. } | Stage::LetGo { .. })
        };
        let new = self.prompts.iter().filter(|(id, prompt)| owes(id, &prompt.stage));
        let new: Vec<Held> = new.map(|(id, prompt)| Held { id: id.clone(), text: prompt.text.clone() }).collect();
        if !new.is_empty() && writer.failure().is_some() {
            return;
        }
        let stands = |id: &String| self.prompts.get(id).is_some_and(|prompt| !matches!(prompt.stage, Stage::Foreign { .. }));
        let gone = self.lines.said.iter().filter(|(id, _)| !stands(id));
        let mut gone: Vec<_> = gone.map(|(id, went)| (id.clone(), went.clone())).collect();
        let ids = |gone: &[(String, _)]| gone.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        let last = new.len().saturating_sub(1);
        for (at, Held { id, text }) in new.into_iter().enumerate() {
            let replaces = if at == last { std::mem::take(&mut gone) } else { Vec::new() };
            let Ok(receipt) = writer.hold_prompt(&id, &text, ids(&replaces), None) else {
                return;
            };
            replaces.iter().for_each(|(id, _)| self.lines.closed(id));
            self.lines.are(&id, Went::Nowhere);
            self.lines.save(id, receipt, Line::Replaces(replaces));
        }
        if !gone.is_empty() {
            gone.iter().for_each(|(id, _)| self.lines.closed(id));
            writer.let_go_prompts(ids(&gone), None);
        }
        for (id, prompt) in &self.prompts {
            if let Stage::LetGo { from } = &prompt.stage {
                let back = Went::BackFrom(from.clone());
                if self.lines.said.get(id).is_some_and(|said| *said != back) {
                    writer.let_go_prompts(vec![id.clone()], Some(from.clone()));
                    self.lines.are(id, back);
                }
            }
        }
    }

    /// Whether the disk has it that prompt `id`, which waits for the
    /// Session, goes to `to`. Until it has, that is on its way there for
    /// each prompt that waits.
    pub fn handed(&mut self, id: &str, to: &Handed, writer: &mut ThreadWriter) -> bool {
        if self.saved(id) && self.lines.name(id, to) {
            return true;
        }
        if writer.failure().is_some() {
            self.lines.refused_since.get_or_insert_with(ferrite_core::clock::instant);
            return false;
        }
        self.lines.refused_since = None;
        for id in self.ids(|stage| *stage == Stage::Waits(Until::SessionTakes)) {
            if !self.saved(&id) || self.lines.name(&id, to) {
                continue;
            }
            let Ok(receipt) = writer.hand_prompt(&id, to.clone()) else {
                break;
            };
            let before = self.lines.said.insert(id.clone(), Went::To(to.clone())).unwrap_or(Went::Nowhere);
            self.lines.save(id, receipt, Line::Handed(before));
        }
        false
    }

    /// Take what the disk said of the lines handed to it. One it has not
    /// saved in `WITHIN` is given up: no agent gets that prompt, and whoever
    /// sent it has it back; so is all that waits for a disk that refuses the
    /// log as long. `failing` is why it does, if it does.
    pub fn settle(&mut self, failing: Option<&str>) -> Settled {
        let mut settled = Settled::default();
        let unsent = || Stage::Back { prepend: false, notice: Some(unsent(failing)), from: None };
        if self.lines.refused_since.is_some_and(overdue) {
            self.lines.refused_since = None;
            for id in self.ids(|stage| *stage == Stage::Waits(Until::SessionTakes)) {
                self.give(&id, unsent());
            }
            settled.moved = true;
        }
        let over: Vec<(String, Option<Saved>)> = self
            .lines
            .saving
            .iter()
            .map(|(id, saving)| (id, saving.receipt.poll(), overdue(saving.since)))
            .filter(|(_, saved, late)| saved.is_some() || *late)
            .map(|(id, saved, _)| (id.clone(), saved))
            .collect();
        for (id, saved) in over {
            let line = self.lines.saving.shift_remove(&id).expect("it was listed").line;
            settled.moved = true;
            match (saved, line) {
                (Some(Ok(())), _) => {}
                (Some(Err(why)), line) => {
                    self.lines.refused(&id, &line);
                    if matches!(line, Line::Accepted) && self.withdraw(&id) {
                        settled.refused.push((id, why));
                    }
                }
                // Its line may be in the log all the same: `log` says there
                // that it is let go.
                (None, Line::Accepted) => {
                    if self.withdraw(&id) {
                        settled.refused.push((id, late(failing)));
                    }
                }
                (None, Line::Replaces(_) | Line::Handed(_)) => {
                    if matches!(self.prompts.get(&id), Some(Prompt { stage: Stage::Waits(_), .. })) {
                        self.give(&id, unsent());
                    }
                }
            }
        }
        settled
    }

    /// Which prompts the log holds, and where it says each is, all it was told
    /// written there or refused: what a restart hands over with the queue.
    pub fn held_in_the_log(&self) -> Vec<(String, Went)> {
        let mut lines = self.lines.clone();
        for (id, saving) in &self.lines.saving {
            if let Some(Err(_)) = saving.receipt.poll() {
                lines.refused(id, &saving.line);
            }
        }
        lines.said.into_iter().collect()
    }

    /// Prompt `id` is whoever sent it's, not held here. False where it was
    /// not: taken back meanwhile, a window has its text already.
    pub fn withdraw(&mut self, id: &str) -> bool {
        let held = self.holds(id);
        if held {
            self.prompts.shift_remove(id);
        }
        held
    }

    /// Whether the disk has the last line of prompt `id`.
    pub fn saved(&self, id: &str) -> bool {
        self.lines.said.contains_key(id) && !self.lines.saving.contains_key(id)
    }

    /// Whether the line of any prompt is still on its way to the disk.
    pub fn saves(&self) -> bool {
        !self.lines.saving.is_empty()
    }

    /// Whether any prompt waits for the disk, on its way there or not.
    pub fn waits_for_the_disk(&self) -> bool {
        self.saves() || self.lines.refused_since.is_some()
    }

    /// The save the oldest prompt still on its way to the disk waits for.
    pub fn first_save(&self) -> Option<&Receipt> {
        self.lines.saving.first().map(|(_, saving)| &saving.receipt)
    }

    /// The save prompt `id` waits for, while it does.
    pub fn saving(&self, id: &str) -> Option<&Receipt> {
        self.lines.saving.get(id).map(|saving| &saving.receipt)
    }
}

/// Why a prompt the disk has not saved in time is not sent.
pub(in super::super) fn late(failing: Option<&str>) -> String {
    let why = failing.map(|why| format!(" ({why})")).unwrap_or_default();
    format!("the disk did not save it within {} s{why}", WITHIN.as_secs())
}

/// What to say of a prompt given back because of that.
fn unsent(failing: Option<&str>) -> String {
    format!("a prompt was not sent, and is back in the Composer: {}", late(failing))
}

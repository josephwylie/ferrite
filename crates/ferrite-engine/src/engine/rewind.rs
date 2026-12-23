//! Rewind, Edit and Fork: back to before a
//! prompt, in place, or as a new Thread — which may also take the whole
//! conversation. The agent is asked; its answer, read on the pump, cuts the
//! log and then the transcript, hands an Edit's prompt back to the Composer, or
//! opens the fork, focused, with its draft in its Composer.

use super::*;
use crate::providers::{
    Cut, FilesRestored, ForkAck, ForkRequest, Forked, RewindAck, RewindRequest, Rewound,
};
use crate::store::{ResumePoint, Unread};
use ferrite_core::activity::RewindTarget;
use std::sync::mpsc::TryRecvError;

/// How long an agent has to answer a rewind or a fork.
const REWIND_TIMEOUT: Duration = Duration::from_secs(30);

/// A rewind or fork waiting on its agent.
pub(super) struct Rewinding {
    ask: Ask,
    /// The prompt it goes back to; `None` for a fork of the whole
    /// conversation.
    prompt: Option<Prompt>,
    /// How many prompts the cut takes, it among them.
    dropped: u64,
    edit: bool,
    stage: Stage,
}

/// A prompt's words as sent: an Edit's Composer text, and how a Notice names
/// it.
enum Prompt {
    /// Its row was let go of, and its log is being read for them.
    Read(Receiver<Result<Option<(RewindTarget, String)>, Unread>>),
    Known(String),
}

/// How far a rewind or a fork has come.
enum Stage {
    /// Its agent is not ready to be asked.
    Waiting,
    Asked(Answer, Instant),
    /// The agent will cut on its next start, once the log says where that
    /// takes the conversation up.
    Moving {
        saved: Receipt,
        point: ResumePoint,
        files: Option<FilesRestored>,
    },
    /// The agent cut; the log takes it.
    Cut {
        saved: Receipt,
        files: Option<FilesRestored>,
    },
    /// The new Thread is written from this one's log, and opens.
    Forking { fork: ThreadId, opened: Receipt },
}

/// What the agent is to be asked.
#[derive(Clone)]
enum Ask {
    Rewind(RewindRequest),
    /// A fork, with the words its Composer opens holding.
    Fork {
        request: ForkRequest,
        draft: Option<String>,
    },
}

enum Answer {
    Rewind(RewindAck),
    Fork(ForkAck),
}

enum Outcome {
    Rewound(Rewound),
    Forked(Forked),
}

impl Engine {
    /// Go back to before the prompt `prompt` names: it and everything after
    /// it leave the conversation, its files restored first when `files`,
    /// and its words handed back to the Composer when `edit`. Refused, in
    /// words, when it cannot be asked now; the agent's own answer arrives
    /// as the cut or a Notice.
    pub fn rewind(
        &mut self,
        thread: ThreadId,
        prompt: &str,
        files: bool,
        edit: bool,
    ) -> Result<(), String> {
        let state = self.cuttable(thread)?;
        let (named, target) = state.target(prompt)?;
        let request = RewindRequest {
            prompt: prompt.into(),
            latest: target.latest,
            files,
            session: state.resume.clone(),
        };
        self.ask(
            thread,
            Rewinding {
                ask: Ask::Rewind(request),
                prompt: Some(named),
                dropped: target.dropped,
                edit,
                stage: Stage::Waiting,
            },
        )
    }

    /// A new Thread holding `thread`'s conversation up to the prompt
    /// `prompt` names, without it — the whole of it for `None`; it opens,
    /// focused, once the agent says where its conversation comes from,
    /// `draft` waiting in its Composer.
    pub fn fork(
        &mut self,
        thread: ThreadId,
        prompt: Option<&str>,
        draft: Option<String>,
    ) -> Result<(), String> {
        // A fork of the whole conversation cuts nothing: it is asked at any
        // time, mid-turn too, at the conversation as it stands (Claude's
        // side chat). A fork before a prompt cuts, and waits as a rewind.
        let state = match prompt {
            Some(_) => self.cuttable(thread)?,
            None => self.forkable(thread)?,
        };
        let (named, dropped) = match prompt {
            Some(prompt) => {
                let (named, target) = state.target(prompt)?;
                (Some(named), target.dropped)
            }
            None => (None, 0),
        };
        let request = ForkRequest {
            before: prompt.map(str::to_string),
            session: state.resume.clone(),
        };
        self.ask(
            thread,
            Rewinding {
                ask: Ask::Fork { request, draft },
                prompt: named,
                dropped,
                edit: false,
                stage: Stage::Waiting,
            },
        )
    }

    /// `thread`, when a rewind or a fork can be asked of it now.
    fn cuttable(&self, thread: ThreadId) -> Result<&Thread, String> {
        let state = self
            .threads
            .get(&thread)
            .ok_or_else(|| "that Thread is not open".to_string())?;
        match refusal(state) {
            Some(why) => Err(why.into()),
            None => Ok(state),
        }
    }

    /// `thread`, when a fork of its whole conversation can be asked now:
    /// only while no other rewind or fork is under way and its agent is not
    /// changing.
    fn forkable(&self, thread: ThreadId) -> Result<&Thread, String> {
        let state = self
            .threads
            .get(&thread)
            .ok_or_else(|| "that Thread is not open".to_string())?;
        if state.rewinding.is_some() {
            return Err("a rewind is already under way".into());
        }
        if state.replacement.is_some() || state.tuning.is_some() {
            return Err("its agent is changing; try again in a moment".into());
        }
        Ok(state)
    }

    /// Start `thread`'s agent if it must, and leave `pending` for the pump.
    fn ask(&mut self, thread: ThreadId, pending: Rewinding) -> Result<(), String> {
        self.refuse_while_restarting()
            .map_err(|refusal| refusal.to_string())?;
        if !self.start_or_say(thread, &format!("{} failed", pending.noun())) {
            return Err("its agent could not start".into());
        }
        let state = self.threads.get_mut(&thread).expect("checked");
        state.rewinding = Some(pending);
        Ok(())
    }

    /// Ask the agents that can now take their rewind or fork, and carry out
    /// the answers that came back.
    pub(super) fn settle_rewinds(&mut self) -> Vec<PaneUpdate> {
        // A fork opens as any Thread does, and its source hears of it here.
        self.settle_openings();
        let waiting: Vec<ThreadId> = self
            .threads
            .iter()
            .filter(|(_, state)| state.rewinding.is_some())
            .map(|(id, _)| *id)
            .collect();
        let mut settled = Vec::new();
        for id in waiting {
            let mut update = PaneUpdate::new(id);
            update.activity_changed = true;
            let result = match self.step_rewind(id, &mut update) {
                Ok(false) if update.dirty.is_empty() && update.evicted.is_empty() => continue,
                Ok(false) => {
                    settled.push(update);
                    continue;
                }
                Ok(true) => Ok(()),
                Err(error) => Err(error),
            };
            let state = self.threads.get_mut(&id).expect("listed above");
            let ended = state.rewinding.take();
            if let (Err(error), Some(ended)) = (result, ended) {
                state.say(format!("{} failed: {error}", ended.noun()));
            }
            settled.push(update);
        }
        settled
    }

    /// Carry `thread`'s rewind or fork as far as it can come now; whether it
    /// is over.
    fn step_rewind(&mut self, thread: ThreadId, update: &mut PaneUpdate) -> io::Result<bool> {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let pending = state.rewinding.as_mut().expect("checked by caller");
        match std::mem::replace(&mut pending.stage, Stage::Waiting) {
            Stage::Waiting => {
                if state.session.is_none() && state.replacement.is_none() {
                    return Err(io::Error::other("its agent stopped"));
                }
                // Known before anything is cut: a rewind may give them back.
                if !pending.knows_its_prompt()? {
                    return Ok(false);
                }
                let ask = pending.ask.clone();
                let Some(session) = state.started_session() else {
                    return Ok(false);
                };
                let answer = match ask {
                    Ask::Fork { request, .. } => session.fork(request).map(Answer::Fork),
                    Ask::Rewind(request) => session.rewind(request).map(Answer::Rewind),
                }?;
                let pending = state.rewinding.as_mut().expect("checked by caller");
                pending.stage = Stage::Asked(answer, ferrite_core::clock::instant());
                self.step_rewind(thread, update)
            }
            Stage::Asked(answer, asked) => {
                let answered = match &answer {
                    Answer::Rewind(ack) => ack.try_recv().map(|answer| answer.map(Outcome::Rewound)),
                    Answer::Fork(ack) => ack.try_recv().map(|answer| answer.map(Outcome::Forked)),
                };
                match answered {
                    Ok(outcome) => match outcome? {
                        Outcome::Rewound(rewound) => self.record_rewind(thread, rewound, update),
                        Outcome::Forked(forked) => {
                            self.write_fork(thread, forked)?;
                            Ok(false)
                        }
                    },
                    Err(TryRecvError::Empty)
                        if ferrite_core::clock::instant().duration_since(asked) < REWIND_TIMEOUT =>
                    {
                        pending.stage = Stage::Asked(answer, asked);
                        Ok(false)
                    }
                    Err(_) => Err(io::Error::other("its agent did not answer")),
                }
            }
            Stage::Moving { saved, point, files } => match saved.poll() {
                None => {
                    pending.stage = Stage::Moving { saved, point, files };
                    Ok(false)
                }
                Some(moved) => {
                    moved.map_err(io::Error::other)?;
                    // The next Session takes the conversation up before the
                    // prompt; this one still holds all of it.
                    state.resume = Some(point.session.clone());
                    state.resume_at = Some(point);
                    state.end_session();
                    self.record_cut(thread, files, update);
                    Ok(false)
                }
            },
            Stage::Cut { saved, files } => match saved.poll() {
                None => {
                    pending.stage = Stage::Cut { saved, files };
                    Ok(false)
                }
                Some(cut) => {
                    cut.map_err(io::Error::other)?;
                    self.finish_rewind(thread, files);
                    Ok(true)
                }
            },
            Stage::Forking { fork, opened } => match opened.poll() {
                None => {
                    pending.stage = Stage::Forking { fork, opened };
                    Ok(false)
                }
                Some(over) => {
                    over.map_err(io::Error::other)?;
                    self.finish_fork(thread, fork);
                    Ok(true)
                }
            },
        }
    }

    /// The agent cut, or will on its next start, or refused: the log hears
    /// of a cut before anything shows it. Answers whether the rewind is over.
    fn record_rewind(
        &mut self,
        thread: ThreadId,
        rewound: Rewound,
        update: &mut PaneUpdate,
    ) -> io::Result<bool> {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let pending = state.rewinding.as_mut().expect("checked by caller");
        match rewound.cut {
            Cut::Refused(reason) => {
                let kept = rewound
                    .files
                    .map(|files| format!("; {} stay restored", files_restored(&files)))
                    .unwrap_or_default();
                state.say(format!("rewind refused: {reason}{kept}"));
                Ok(true)
            }
            Cut::InPlace => {
                self.record_cut(thread, rewound.files, update);
                Ok(false)
            }
            Cut::ResumeAt { session, at } => {
                let point = ResumePoint {
                    session,
                    at: Some(at),
                    fork: false,
                    drops: Some(pending.request().prompt.clone()),
                };
                pending.stage = Stage::Moving {
                    saved: state.writer.record_resume_at(&point)?,
                    point,
                    files: rewound.files,
                };
                Ok(false)
            }
        }
    }

    /// The agent cut: the log and the transcript follow it as one, so what is
    /// said next comes after the cut in both. Recall and the suggestion
    /// forget what it took.
    fn record_cut(
        &mut self,
        thread: ThreadId,
        files: Option<FilesRestored>,
        update: &mut PaneUpdate,
    ) {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let pending = state.rewinding.as_ref().expect("checked by caller");
        let (prompt, dropped) = (pending.request().prompt.clone(), pending.dropped);
        let cut = state.apply(Input::Rewind { prompt, dropped });
        update.dirty.extend(cut.dirty);
        update.evicted.extend(cut.evicted);
        state.prompt_history.forget_latest(dropped as usize);
        state.invalidate_suggestion();
        let saved = state.writer.ended();
        state.activity.tell_after(saved.clone());
        let pending = state.rewinding.as_mut().expect("checked by caller");
        pending.stage = Stage::Cut { saved, files };
    }

    /// The disk has the cut: it is said, and an Edit's prompt goes back to
    /// the Composer.
    fn finish_rewind(&mut self, thread: ThreadId, files: Option<FilesRestored>) {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let pending = state.rewinding.take().expect("checked by caller");
        let text = pending.text().unwrap_or_default();
        if pending.edit {
            state.native_queue.give_back(text.to_owned(), false);
        }
        let restored = files
            .map(|files| format!(" · {} restored", files_restored(&files)))
            .unwrap_or_default();
        state.say(format!(
            "rewound to before \u{201c}{}\u{201d}{restored}",
            title_from_prompt(text)
        ));
    }

    /// The agent said where the fork's conversation comes from: the new
    /// Thread is written from this one's log.
    fn write_fork(&mut self, thread: ThreadId, forked: Forked) -> io::Result<()> {
        let native = match forked {
            Forked::Thread(session) => Some(ResumePoint {
                session,
                at: None,
                fork: false,
                drops: None,
            }),
            Forked::ResumeAt { session, at } => Some(ResumePoint {
                session,
                at,
                fork: true,
                drops: None,
            }),
            Forked::Fresh => None,
        };
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        // The turn may go on meanwhile: the fork ends where the agent forked.
        let source = self.store.log_at(thread, &mut state.writer);
        let pending = state.rewinding.as_ref().expect("checked by caller");
        let Ask::Fork { request, .. } = &pending.ask else {
            unreachable!("a fork's answer");
        };
        let before = request.before.clone();
        // It has no Session of its own to ask yet: what this Thread's agent
        // said, the permission mode among it, is the fork's until its own
        // says otherwise.
        let said = state.announced.hand_on();
        let (fork, opened) = self.fork_apart(source, before, native, said)?;
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let pending = state.rewinding.as_mut().expect("checked by caller");
        pending.stage = Stage::Forking { fork, opened };
        Ok(())
    }

    /// The new Thread opened: its draft goes in its Composer, and the windows
    /// land on it (Claude opens a fork), unless it was closed at once.
    fn finish_fork(&mut self, thread: ThreadId, fork: ThreadId) {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let pending = state.rewinding.take().expect("checked by caller");
        state.say(match pending.text() {
            Some(text) => format!(
                "forked into a new Thread before \u{201c}{}\u{201d}",
                title_from_prompt(text)
            ),
            None => "forked into a new Thread".to_string(),
        });
        let Ask::Fork { draft, .. } = pending.ask else {
            unreachable!("a fork's answer");
        };
        let Some(state) = self.threads.get_mut(&fork) else {
            return;
        };
        if let Some(draft) = draft {
            state.native_queue.give_back(draft, false);
        }
        self.ask_focus(fork, Some(thread));
    }
}

impl Rewinding {
    /// Whether the words of its prompt are here by now.
    fn knows_its_prompt(&mut self) -> io::Result<bool> {
        let Some(Prompt::Read(read)) = &self.prompt else {
            return Ok(true);
        };
        let read = match read.try_recv() {
            Err(TryRecvError::Empty) => return Ok(false),
            Err(TryRecvError::Disconnected) => Err("its read stopped".into()),
            Ok(read) => read.map_err(|error| error.to_string()),
        };
        let read = read.map_err(|error| io::Error::other(format!("its log could not be read: {error}")))?;
        let (_, text) = read.ok_or_else(|| io::Error::other(GONE))?;
        self.prompt = Some(Prompt::Known(text));
        Ok(true)
    }

    /// Whether the words of its prompt are being read, as `knows_its_prompt`
    /// last saw it.
    pub(super) fn reads_its_prompt(&self) -> bool {
        matches!(self.prompt, Some(Prompt::Read(_)))
    }

    fn text(&self) -> Option<&str> {
        match self.prompt.as_ref()? {
            Prompt::Known(text) => Some(text),
            Prompt::Read(_) => None,
        }
    }

    /// Whether what is asked of the agent from here on waits until this is
    /// over: a prompt sent before the cut would go with it. A fork leaves
    /// this Thread whole.
    pub(super) fn holds(&self) -> bool {
        matches!(self.ask, Ask::Rewind(_))
    }

    /// Whether the cut is on its way to the log.
    pub(super) fn cutting(&self) -> bool {
        matches!(self.stage, Stage::Moving { .. } | Stage::Cut { .. })
    }

    /// Whether its agent has answered, and it waits for the disk alone.
    pub(super) fn answered(&self) -> bool {
        self.cutting() || matches!(self.stage, Stage::Forking { .. })
    }

    fn request(&self) -> &RewindRequest {
        match &self.ask {
            Ask::Rewind(request) => request,
            Ask::Fork { .. } => unreachable!("a fork cuts nothing"),
        }
    }

    /// How a Notice names this ask.
    fn noun(&self) -> &'static str {
        match self.ask {
            Ask::Rewind(_) => "rewind",
            Ask::Fork { .. } => "fork",
        }
    }
}

/// Why `state` cannot be rewound or forked now, if it cannot: the cut
/// never races a turn, a queue or a question.
fn refusal(state: &Thread) -> Option<&'static str> {
    if state.rewinding.is_some() {
        return Some("a rewind is already under way");
    }
    if state.busy() || state.activity.view().main_operator_turn() {
        return Some("a turn is running; stop it first");
    }
    if state.native_queue.pending() || !state.native_queue.awaiting().is_empty() {
        return Some("prompts are queued; send or take them back first");
    }
    if !state.activity.view().decisions().is_empty() {
        return Some("a request waits for an answer");
    }
    if state.replacement.is_some() || state.tuning.is_some() {
        return Some("its agent is changing; try again in a moment");
    }
    None
}

/// What a prompt that is not in the conversation any more is refused with.
const GONE: &str = "that prompt can no longer be rewound to";

impl Thread {
    /// The prompt `prompt` names, and where a cut before it goes.
    fn target(&self, prompt: &str) -> Result<(Prompt, RewindTarget), String> {
        let main = self.activity.view().main();
        let target = main.rewind_target(prompt).ok_or(GONE)?;
        let named = match main.transcript().prompt(target.prompt) {
            Some(text) => Prompt::Known(text.to_owned()),
            None => {
                let (id, end) = (prompt.to_owned(), self.writer.end());
                Prompt::Read(self.desk.ask(move |pages| pages.rewind_target(&id, end)))
            }
        };
        Ok((named, target))
    }
}

/// A restore as a Notice says it: `2 files, +3 −7`.
fn files_restored(files: &FilesRestored) -> String {
    let noun = if files.files == 1 { "file" } else { "files" };
    format!(
        "{} {noun}, +{} \u{2212}{}",
        files.files, files.insertions, files.deletions
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restore_reads_as_files_and_lines() {
        let files = FilesRestored {
            files: 2,
            insertions: 3,
            deletions: 7,
        };
        assert_eq!(files_restored(&files), "2 files, +3 \u{2212}7");
    }
}

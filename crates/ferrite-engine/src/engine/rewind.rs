//! Rewind, Edit and Fork: back to before a
//! prompt, in place, or as a new Thread — which may also take the whole
//! conversation. The agent is asked; its answer, read on the pump, cuts the
//! log and then the transcript, hands an Edit's prompt back to the Composer, or
//! opens the fork, focused, with its draft in its Composer.

use super::*;
use crate::providers::{
    Cut, FilesRestored, ForkAck, ForkRequest, Forked, RewindAck, RewindRequest, Rewound,
};
use crate::store::ResumePoint;

/// How long an agent has to answer a rewind or a fork.
const REWIND_TIMEOUT: Duration = Duration::from_secs(30);

/// A rewind or fork waiting on its agent.
pub(super) struct Rewinding {
    ask: Ask,
    /// The prompt's words: an Edit's Composer text, and how a Notice
    /// names it; `None` for a fork of the whole conversation.
    text: Option<String>,
    /// How many prompts the cut takes, it among them.
    dropped: u64,
    edit: bool,
    stage: Stage,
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
        let (text, dropped, latest) = target(state.transcript(), prompt)?;
        let request = RewindRequest {
            prompt: prompt.into(),
            latest,
            files,
            session: state.resume.clone(),
        };
        self.ask(
            thread,
            Rewinding {
                ask: Ask::Rewind(request),
                text: Some(text),
                dropped,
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
        let (text, dropped) = match prompt {
            Some(prompt) => {
                let (text, dropped, _) = target(state.transcript(), prompt)?;
                (Some(text), dropped)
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
                text,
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
                Ok(false) => continue,
                Ok(true) => Ok(()),
                Err(error) => Err(error),
            };
            let state = self.threads.get_mut(&id).expect("listed above");
            let ended = state.rewinding.take();
            if let (Err(error), Some(ended)) = (result, ended) {
                state.apply(Input::Notice(format!("{} failed: {error}", ended.noun())));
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
                        Outcome::Rewound(rewound) => self.record_rewind(thread, rewound),
                        Outcome::Forked(forked) => {
                            self.write_fork(thread, forked)?;
                            Ok(false)
                        }
                    },
                    Err(std::sync::mpsc::TryRecvError::Empty)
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
                    self.record_cut(thread, files);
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
                    self.finish_rewind(thread, files, update);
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
    fn record_rewind(&mut self, thread: ThreadId, rewound: Rewound) -> io::Result<bool> {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let pending = state.rewinding.as_mut().expect("checked by caller");
        match rewound.cut {
            Cut::Refused(reason) => {
                let kept = rewound
                    .files
                    .map(|files| format!("; {} stay restored", files_restored(&files)))
                    .unwrap_or_default();
                state.apply(Input::Notice(format!("rewind refused: {reason}{kept}")));
                Ok(true)
            }
            Cut::InPlace => {
                self.record_cut(thread, rewound.files);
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

    fn record_cut(&mut self, thread: ThreadId, files: Option<FilesRestored>) {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let pending = state.rewinding.as_mut().expect("checked by caller");
        let saved = state
            .writer
            .record_rewind(&pending.request().prompt, pending.dropped);
        pending.stage = Stage::Cut { saved, files };
    }

    /// The log holds the cut: the transcript follows it, recall and the
    /// suggestion forget what it took, and an Edit's prompt goes back to the
    /// Composer.
    fn finish_rewind(
        &mut self,
        thread: ThreadId,
        files: Option<FilesRestored>,
        update: &mut PaneUpdate,
    ) {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let pending = state.rewinding.take().expect("checked by caller");
        let cut = state.apply(Input::Rewind {
            prompt: pending.request().prompt.clone(),
            dropped: pending.dropped,
        });
        update.dirty.extend(cut.dirty);
        update.evicted.extend(cut.evicted);
        state.prompt_history.forget_latest(pending.dropped as usize);
        state.invalidate_suggestion();
        let text = pending.text.unwrap_or_default();
        if pending.edit {
            state.native_queue.give_back(text.clone(), false);
        }
        let restored = files
            .map(|files| format!(" · {} restored", files_restored(&files)))
            .unwrap_or_default();
        state.apply(Input::Notice(format!(
            "rewound to before \u{201c}{}\u{201d}{restored}",
            title_from_prompt(&text)
        )));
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
        state.apply(Input::Notice(match &pending.text {
            Some(text) => format!(
                "forked into a new Thread before \u{201c}{}\u{201d}",
                title_from_prompt(text)
            ),
            None => "forked into a new Thread".to_string(),
        }));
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

/// The prompt `prompt` names in `transcript`: its words as sent, how many
/// prompts a cut there takes, and the id of the latest prompt the operator
/// saw. The first prompt under that id (`Transcript::truncate_from`): an
/// older log's echo of it shares the id and has lost its skill's `/name`.
fn target(
    transcript: &ferrite_core::transcript::Transcript,
    prompt: &str,
) -> Result<(String, u64, Option<String>), String> {
    let blocks = transcript.blocks();
    let at = blocks
        .iter()
        .position(|block| block.prompt_id.as_deref() == Some(prompt))
        .ok_or_else(|| "that prompt can no longer be rewound to".to_string())?;
    let ferrite_core::transcript::Body::Prompt(text) = &blocks[at].body else {
        return Err("that is not a prompt".into());
    };
    let prompts = || {
        blocks
            .iter()
            .filter(|block| matches!(block.body, ferrite_core::transcript::Body::Prompt(_)))
    };
    let dropped = prompts().filter(|block| block.id >= blocks[at].id).count() as u64;
    let latest = prompts().last().and_then(|block| block.prompt_id.clone());
    Ok((text.clone(), dropped, latest))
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

    /// An older log's echo of a prompt shares its id and lost its skill's
    /// `/name`: the rewind names the prompt as sent, and takes both.
    #[test]
    fn a_rewind_names_the_prompt_as_sent_over_its_old_echo() {
        let mut transcript = ferrite_core::transcript::Transcript::default();
        for (text, id) in [
            ("earlier", "p0"),
            ("/skill-x just a test", "p1"),
            ("just a test", "p1"),
        ] {
            transcript.apply(Input::Prompt(text.into()));
            transcript.apply(Input::PromptObservation {
                sent_at: "12:48 pm".into(),
                prompt_id: Some(id.into()),
            });
        }
        let (text, dropped, latest) = target(&transcript, "p1").unwrap();
        assert_eq!(text, "/skill-x just a test");
        assert_eq!(dropped, 2);
        assert_eq!(latest.as_deref(), Some("p1"));
    }
}

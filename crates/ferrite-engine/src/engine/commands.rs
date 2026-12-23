//! A client's acts, as protocol commands (ADR 0025): each one the Engine
//! carries out and answers. What only the Server can do — rereading
//! settings, searching a Session's files, stopping or restarting itself —
//! is the Server's own, not here.

use super::*;
use ferrite_core::protocol::{
    Done, ErrorCode, NoticeAction, Op, ProjectAction, WireAnswer, WireChoice, WireDirection, WireError,
    WireHandle,
};

/// What a command came to: a result to reply `ok` with, or why not.
pub type Executed = Result<Option<Done>, WireError>;

fn refused(code: ErrorCode, message: impl ToString) -> WireError {
    WireError {
        code,
        message: message.to_string(),
    }
}

fn failed(error: impl ToString) -> WireError {
    refused(ErrorCode::Failed, error)
}

fn unknown() -> WireError {
    refused(ErrorCode::Unsupported, "this server does not know that")
}

/// Whether `op` never touches its Thread's transcript, so it leaves a
/// let-go one let go (ADR 0032): a window's worktree listing on every tick,
/// the Subject it shows, a rename, the operator's own prompts held aside,
/// and what ends the Thread. Any other act reads it back first.
fn is_routine(op: &Op) -> bool {
    matches!(
        op,
        Op::WorktreesListed { .. }
            | Op::ShowSubject { .. }
            | Op::Snooze { .. }
            | Op::Rename { .. }
            | Op::Park { .. }
            | Op::Delete { .. }
            | Op::Unqueue { .. }
            | Op::CancelQueued { .. }
            | Op::TakeRecovered { .. }
            | Op::Recall { .. }
            | Op::LocalServers { .. }
    )
}

/// The folders `op` names that are looked at before it is carried out
/// (`Looked`): the roots it may register.
pub fn folders(op: &Op) -> Vec<PathBuf> {
    match op {
        Op::Open { workspace, .. } | Op::Bootstrap { workspace, .. } => match workspace {
            WireChoice::Main { checkout } | WireChoice::Branch { checkout, .. } | WireChoice::NewBranch { checkout } => {
                vec![checkout.clone()]
            }
            WireChoice::NewWorktree { repo }
            | WireChoice::ExistingWorktree { repo, .. }
            | WireChoice::NamedWorktree { repo, .. } => vec![repo.clone()],
            WireChoice::Unknown => Vec::new(),
        },
        Op::Project { action } => match action {
            ProjectAction::Register { roots } | ProjectAction::AddDirectories { roots, .. } => roots.clone(),
            ProjectAction::ReplaceDirectory { root, .. } => vec![root.clone()],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// The prompt an act sends, if it sends one, for the answer once the act's
/// saves are over.
pub struct Sent(Option<(ThreadId, Option<String>)>);

impl Sent {
    pub fn of(op: &Op) -> Self {
        Self(match op {
            Op::Send { thread, prompt_id, .. } => Some((*thread, prompt_id.clone())),
            _ => None,
        })
    }

    /// What the act gave, as it stands now: `Done::Held` is said of a prompt
    /// that waits for its agent, not of one that waited for the disk alone.
    pub fn answer(self, engine: &Engine, executed: Executed) -> Executed {
        match (self.0, executed) {
            (Some((thread, id)), Ok(Some(Done::Held))) if !engine.still_holds(thread, id.as_deref()) => Ok(None),
            (_, executed) => executed,
        }
    }
}

impl Engine {
    /// What must be over before `op` is carried out: its Thread's opening,
    /// or its reading back, or what holds up a new Thread.
    pub fn ready_for(&mut self, op: &Op) -> Option<Receipt> {
        let turn = op.thread().and_then(|thread| match is_routine(op) {
            true => self.waits_for(thread),
            false => self.ready(thread),
        });
        let prompts = matches!(op, Op::Send { .. } | Op::Queue { .. });
        let turn = turn.or_else(|| op.thread().filter(|_| prompts).and_then(|thread| self.ready_for_prompt(thread)));
        let starts = matches!(op, Op::Open { .. } | Op::Bootstrap { .. } | Op::Fork { .. } | Op::Import { .. });
        turn.or_else(|| self.start_waits_for().filter(|_| starts))
    }

    /// `execute`, waiting for the disk: for a host with nothing else to
    /// serve.
    pub fn execute_saved(&mut self, op: &Op) -> Executed {
        let sent = Sent::of(op);
        let before = self.know(Looked::at(folders(op)));
        let executed = self.saved(failed, |engine| engine.execute(op));
        self.know(before);
        sent.answer(self, executed)
    }

    pub fn execute(&mut self, op: &Op) -> Executed {
        if let Some(thread) = op.thread().filter(|_| !is_routine(op)) {
            self.hold(thread);
        }
        match op {
            Op::Open {
                provider,
                workspace,
            } => {
                let workspace = workspace.try_into().map_err(|_| unknown())?;
                self.open(*provider, workspace)
                    .map(|thread| Some(Done::Thread { thread }))
                    .map_err(failed)
            }
            Op::Send {
                thread,
                text,
                prompt_id,
            } => {
                self.open_thread(thread)?;
                match self.send_as(*thread, text.clone(), prompt_id.as_deref()) {
                    Admission::Held => Ok(Some(Done::Held)),
                    Admission::Refused(refusal) => Err(failed(refusal)),
                    Admission::Delivered | Admission::Unconfirmed(_) => Ok(None),
                    Admission::NotSent(why) => Err(failed(why)),
                }
            }
            Op::Queue {
                thread,
                text,
                prompt_id,
                follow_up,
            } => {
                if self.queue_as(*thread, text.clone(), prompt_id.as_deref(), *follow_up) {
                    Ok(None)
                } else {
                    Err(failed("the provider did not take the prompt"))
                }
            }
            Op::Unqueue { thread } => Ok(self.unqueue(*thread).map(|text| Done::Text { text })),
            Op::CancelQueued {
                thread,
                restore,
                edit,
                item,
            } => {
                if *edit {
                    self.edit_queued(*thread, item.as_deref());
                } else {
                    self.cancel_queued(*thread, item.as_deref(), *restore);
                }
                Ok(None)
            }
            Op::Rewind {
                thread,
                prompt,
                files,
                edit,
            } => {
                self.open_thread(thread)?;
                self.rewind(*thread, prompt, *files, *edit)
                    .map(|()| None)
                    .map_err(failed)
            }
            Op::Fork {
                thread,
                prompt,
                draft,
            } => {
                self.open_thread(thread)?;
                self.fork(*thread, prompt.as_deref(), draft.clone())
                    .map(|()| None)
                    .map_err(failed)
            }
            Op::TakeRecovered { thread } => Ok(self
                .take_retrieved_prompt(*thread)
                .map(|(text, prepend)| Done::Recovered { text, prepend })),
            Op::Recall {
                thread,
                direction,
                draft,
            } => {
                let direction = match direction {
                    WireDirection::Older => HistoryDirection::Older,
                    WireDirection::Newer => HistoryDirection::Newer,
                    WireDirection::Unknown => return Err(unknown()),
                };
                Ok(self
                    .recall_prompt(*thread, direction, draft)
                    .map(|text| Done::Text { text }))
            }
            Op::Interrupt { thread } => {
                self.open_thread(thread)?;
                self.interrupt(*thread);
                // Stopping the agent stops its PR watches too (T3's Stop).
                self.end_pr_watches(*thread).map_err(failed)?;
                Ok(None)
            }
            Op::SendQueuedNow { thread, item } => {
                self.open_thread(thread)?;
                self.send_queued_now(*thread, item);
                Ok(None)
            }
            Op::StopSubagent { thread, key } => {
                self.open_thread(thread)?;
                self.stop_subagent(*thread, &AgentKey::from_stored(key.clone()));
                Ok(None)
            }
            Op::Answer {
                thread,
                handle,
                answer,
            } => self.answer_decision(*thread, handle, answer),
            Op::Control { thread, control } => {
                let control = control.try_into().map_err(|_| unknown())?;
                self.control(*thread, control)
                    .map(|()| None)
                    .map_err(failed)
            }
            Op::SetModel { thread, model } => self
                .set_model(*thread, model.clone())
                .map(|()| None)
                .map_err(failed),
            Op::SetEffort { thread, effort } => self
                .set_effort(*thread, effort.clone())
                .map(|()| None)
                .map_err(failed),
            Op::PinAccount { thread, account } => {
                let pin = account
                    .as_ref()
                    .map(|account| account.try_into().map_err(|_| unknown()))
                    .transpose()?;
                self.pin_account(*thread, pin).map(|()| None).map_err(failed)
            }
            Op::SetProvider {
                thread,
                provider,
                model,
            } => self
                .set_provider(
                    *thread,
                    ProviderChoice {
                        provider: *provider,
                        model: model.clone(),
                    },
                )
                .map(|()| None)
                .map_err(failed),
            Op::StartFresh { thread } => self
                .start_fresh_conversation(*thread)
                .map(|()| None)
                .map_err(failed),
            Op::Snooze { thread, until } => self
                .snooze_thread(*thread, *until)
                .map(|()| None)
                .map_err(failed),
            Op::Rename { thread, title } => self
                .rename_thread(*thread, title)
                .map(|()| None)
                .map_err(failed),
            // A new watch is the Server's watcher's (ADR 0046): it reads
            // the PR first. Stopping one is the Thread's own.
            Op::WatchPr {
                watching: true, ..
            } => Err(failed("Watching a pull request needs the Ferrite server.")),
            // Only a Server follows Delegates (ADR 0047).
            Op::CancelDelegate { .. } => Err(failed("Cancelling a Delegate needs the Ferrite server.")),
            Op::LocalServers { thread } => self
                .local_servers(*thread)
                .servers()
                .map(|servers| Some(Done::LocalServers { servers }))
                .map_err(failed),
            Op::WatchPr {
                thread,
                url,
                watching: false,
            } => {
                let target = ferrite_core::pull_request::Target::of_url(url)
                    .ok_or_else(|| failed("Name the pull request by its GitHub url."))?;
                self.unwatch_pr(*thread, &target)
                    .map(|_| Some(Done::PrWatch { watching: false }))
                    .map_err(failed)
            }
            Op::Park { thread } => self.park(*thread).map(|()| None).map_err(failed),
            Op::Revive { thread } => self.revive(*thread, None).map(|()| None).map_err(failed),
            Op::Delete { thread } => self.delete(*thread).map(|()| None).map_err(failed),
            Op::Import { path } => self
                .import(crate::import::read(path).map_err(failed)?)
                .map(|thread| Some(Done::Thread { thread }))
                .map_err(failed),
            Op::Project { action } => self.project(action),
            Op::Notice { action } => {
                self.notice(action);
                Ok(None)
            }
            Op::CliReplaced { provider } => {
                self.end_stale_sessions(*provider);
                self.rediscover_models();
                Ok(None)
            }
            Op::WorktreesListed {
                thread,
                listed,
                age_ms,
            } => {
                let taken_at = ferrite_core::clock::instant()
                    .checked_sub(Duration::from_millis(*age_ms))
                    .unwrap_or(self.boot);
                let changed = self.worktrees_listed(*thread, listed.clone(), taken_at);
                Ok(Some(Done::Changed { changed }))
            }
            Op::LoadSubject {
                thread,
                subject,
                retry,
            } => {
                let subject = subject.try_into().map_err(|_| unknown())?;
                if *retry {
                    self.retry_subject_history(*thread, &subject)
                } else {
                    self.ensure_subject_history(*thread, &subject)
                }
                .map(|changed| Some(Done::Changed { changed }))
                .map_err(failed)
            }
            Op::ShowSubject { thread, subject } => {
                let subject = subject.try_into().map_err(|_| unknown())?;
                self.set_visible_subject(*thread, subject);
                Ok(None)
            }
            Op::Say { thread, text } => {
                self.open_thread(thread)?;
                self.apply_input(*thread, Input::Notice(text.clone()));
                Ok(None)
            }
            Op::BrowserDispatch { .. }
            | Op::BrowserCapture { .. }
            | Op::BrowserCaptureImage { .. }
            | Op::BrowserProtect { .. }
            | Op::BrowserRelease { .. }
            | Op::BrowserReclaim { .. }
            | Op::BrowserReclaimed { .. }
            | Op::BrowserPage { .. }
            | Op::BrowserSettled { .. }
            | Op::BrowserInput { .. }
            | Op::BrowserAttach { .. }
            | Op::Browser { .. }
            | Op::SettingsChanged
            | Op::ServerDefaults { .. }
            | Op::Cli { .. }
            | Op::SignIn { .. }
            | Op::Accounts { .. }
            | Op::Bootstrap { .. }
            | Op::CancelBootstrap { .. }
            | Op::SearchFiles { .. }
            | Op::ReadTranscript { .. }
            | Op::Focused { .. }
            | Op::Composing { .. }
            | Op::ListDir { .. }
            | Op::FileOperation { .. }
            | Op::Attachment { .. }
            | Op::Tree { .. }
            | Op::Changes { .. }
            | Op::Search { .. }
            | Op::ListRepo { .. }
            | Op::MachineLoad
            | Op::Repositories
            | Op::ListCommands { .. }
            | Op::ListSessions { .. }
            | Op::UsageHistory
            | Op::ReviewDiff { .. }
            | Op::ReviewRead { .. }
            | Op::ReviewPullRequestDiff { .. }
            | Op::ListCommits { .. }
            | Op::SearchRepo { .. }
            | Op::ReadFile { .. }
            | Op::ReviewPullRequest { .. }
            | Op::WritePullRequest { .. }
            | Op::ReadCheckLog { .. }
            | Op::ListPullRequests { .. }
            | Op::ListFiles { .. }
            | Op::ListBases { .. }
            | Op::PickBase { .. }
            | Op::PullRequest { .. }
            | Op::Restart { .. }
            | Op::Stop { .. }
            | Op::Task { .. }
            | Op::Workflow { .. }
            | Op::GitHub { .. }
            | Op::Coordinator { .. }
            // Groups are gone; an older window may still ask.
            | Op::Group { .. }
            | Op::Layout { .. }
            | Op::ReviveGroup { .. }
            | Op::Unknown => Err(unknown()),
        }
    }

    /// A window's first send, tagged `tag` so its settling
    /// (`take_bootstrap_results`) names it: the Thread it starts. A Group an
    /// older window names is not joined. A pin it names is the Thread's
    /// before its first Session starts, which runs on it.
    pub fn bootstrap_command(
        &mut self,
        tag: DraftId,
        op: &Op,
    ) -> Result<ThreadId, WireError> {
        let Op::Bootstrap {
            provider,
            model,
            effort,
            permission_mode,
            account,
            workspace,
            prompt,
            ..
        } = op
        else {
            return Err(unknown());
        };
        let workspace = workspace.try_into().map_err(|_| unknown())?;
        let pin = account
            .as_ref()
            .map(|account| account.try_into().map_err(|_| unknown()))
            .transpose()?;
        let choice = ProviderChoice {
            provider: *provider,
            model: model.clone(),
        };
        let launch = Launch {
            permission_mode: permission_mode.clone(),
            pin,
            ..Launch::default()
        };
        self.bootstrap_draft(tag, choice, workspace, prompt, effort.clone(), launch)
            .map_err(failed)
    }

    fn open_thread(&self, thread: &ThreadId) -> Result<(), WireError> {
        if self.threads.contains_key(thread) {
            Ok(())
        } else {
            Err(refused(ErrorCode::UnknownThread, "that Thread is not open"))
        }
    }

    /// The first valid answer wins: a Decision no longer pending was
    /// answered (or withdrawn) already. A request id is unique only within
    /// one Session, so the handle's generation must be this Session's.
    fn answer_decision(
        &mut self,
        thread: ThreadId,
        handle: &WireHandle,
        answer: &WireAnswer,
    ) -> Executed {
        let answer = answer.try_into().map_err(|_| unknown())?;
        let state = self
            .threads
            .get(&thread)
            .ok_or_else(|| refused(ErrorCode::UnknownThread, "that Thread is not open"))?;
        let handle = DecisionHandle::from(handle);
        let Some(pending) = state
            .activity
            .view()
            .decisions()
            .iter()
            .find(|pending| pending.handle == handle && !pending.submitting)
        else {
            return Err(refused(
                ErrorCode::AlreadyAnswered,
                "this request was already answered",
            ));
        };
        pending
            .decision
            .kind
            .validate_answer(&answer)
            .map_err(|reason| refused(ErrorCode::InvalidAnswer, reason))?;
        match self.respond_decision(thread, &handle, answer) {
            Ok(true) => Ok(None),
            Ok(false) => Err(refused(
                ErrorCode::AlreadyAnswered,
                "this request was already answered",
            )),
            // The provider refused what only it can judge (a choice it never
            // offered); the Decision is still pending.
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                Err(refused(ErrorCode::InvalidAnswer, error))
            }
            Err(error) => Err(failed(error)),
        }
    }

    fn project(&mut self, action: &ProjectAction) -> Executed {
        let done = |project| Some(Done::Project { project });
        match action {
            ProjectAction::Register { roots } => self.register_project_directories(roots).map(done),
            ProjectAction::AddDirectories { project, roots } => {
                self.add_project_directories(*project, roots).map(|()| None)
            }
            ProjectAction::ReplaceDirectory {
                project,
                index,
                root,
            } => self
                .replace_project_directory(*project, *index, root)
                .map(|()| None),
            ProjectAction::RemoveDirectory { project, index } => self
                .remove_project_directory(*project, *index)
                .map(|()| None),
            ProjectAction::Remove { project } => self.remove_project(*project).map(|()| None),
            ProjectAction::Rename { project, title } => {
                self.rename_project(*project, title).map(|()| None)
            }
            ProjectAction::Unknown => return Err(unknown()),
        }
        .map_err(failed)
    }

    fn notice(&mut self, action: &NoticeAction) {
        let decision = |thread: &ThreadId, handle: &WireHandle| DecisionNoticeId {
            thread: *thread,
            handle: handle.into(),
        };
        match action {
            NoticeAction::Open { notice } => {
                self.open_notice(NoticeId::from_u64(*notice));
            }
            NoticeAction::Dismiss { notice } => {
                self.dismiss_notice(NoticeId::from_u64(*notice));
            }
            NoticeAction::OpenDecision { thread, handle } => {
                self.open_decision_notice(&decision(thread, handle));
            }
            NoticeAction::DismissDecision { thread, handle } => {
                self.dismiss_decision_notice(&decision(thread, handle));
            }
            NoticeAction::Read => self.mark_notices_read(),
            NoticeAction::Clear => self.clear_notices(),
            NoticeAction::Seen { thread } => {
                self.acknowledge_seen(&[*thread]);
            }
            NoticeAction::Unseen { thread } => {
                self.mark_unread(*thread);
            }
            NoticeAction::Unknown => {}
        }
    }
}

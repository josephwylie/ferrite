//! Reopening a parked Thread (ADR 0018, 0032). The read (its log read from
//! the bounded base, its history replayed, its own files amended and
//! marked open) touches nothing of the Engine's, so it runs on whichever
//! thread its caller likes. A Server's launch reads its open Threads side
//! by side, and its pump only takes each one in.

use super::*;
use crate::store::Revival;

/// A parked Thread to reopen (`Engine::reopen_later`), read on any thread.
pub struct Reopen {
    thread: ThreadId,
    launch: Option<Launch>,
    store: Store,
    boot: Instant,
    /// The registry as the Engine held it: whose a vanished worktree is.
    registry: ferrite_core::project::Projects,
}

/// A parked Thread read (`Reopen::read`), for the Engine to take in.
pub struct Reopened {
    thread: ThreadId,
    /// Its log as read, the writer still in it.
    revival: Revival,
    /// Its history replayed.
    start: Start,
    /// When it was replayed: it is not let go again for a while.
    read_at: Option<Instant>,
    /// Where the read differs from the log: an agent's worktree gone while
    /// parked goes back to main; a launch, or the saved arguments, name the
    /// model, the effort and the conversation.
    workspace: Option<WorkspaceBinding>,
    model: Option<String>,
    effort: Option<String>,
    resume: Option<String>,
    agent_args: Option<launch_args::LaunchArgs>,
    /// What its first Session starts with.
    first_args: Option<launch_args::LaunchArgs>,
}

impl Reopen {
    /// Read the Thread's log from its bounded base and replay it with
    /// nothing running, amend what reopening changes, and mark it open.
    pub fn read(self) -> Result<Reopened, LoadError> {
        let Self {
            thread,
            launch,
            store,
            boot,
            registry,
        } = self;
        // Bounded: what Activity retains, not the whole log (ADR 0009).
        let mut revival = store.revive(thread)?;
        let snapshot = revival.snapshot();
        let provider = snapshot.provider();
        // The board may still remember the Provider from before a handover.
        // Its flags and resume id belong to that Provider alone;
        // keep the Thread's current conversation and saved launch instead.
        let launch = launch.filter(|launch| {
            launch
                .launch_provider
                .is_none_or(|target| target == provider)
        });
        let mut workspace = snapshot.workspace();
        let model = snapshot.model();
        let effort = snapshot.effort();
        let resume = match &launch {
            Some(launch) => launch.resume.clone(),
            None => snapshot.resume_target().map(str::to_string),
        };
        // A worktree the agent made and the Thread followed into is the
        // agent's, not Ferrite's: gone while parked, the Thread goes back
        // to main rather than rebuilding somebody else's tree. Ferrite's
        // own (registered, or pre-registry under the store) are recreated
        // when its Session starts, as ever.
        if let Some(WorkspaceBinding::Worktree { repo, path }) = &workspace {
            if !path.exists()
                && registry.branch_for(path).is_none()
                && !path.starts_with(store.dir())
            {
                let main = WorkspaceBinding::Main {
                    checkout: repo.clone(),
                };
                store.set_workspace(thread, &main, Some(revival.writer()))?;
                workspace = Some(main);
            }
        }
        let saved = launch_args::path(store.dir(), thread);
        // A new launch's own arguments start this Session; every later one
        // starts with what is saved of them. The model and effort a launch
        // names are the Thread's, as at its start; those an earlier Ferrite
        // saved among the arguments move to its header now.
        let (mut first_args, unreadable_args) = match &launch {
            Some(launch) => (launch_args::LaunchArgs::of(provider, launch), None),
            None => match launch_args::load(&saved) {
                Ok(saved) => (saved, None),
                Err(error) => (None, Some(error)),
            },
        };
        let named = first_args
            .as_mut()
            .map(launch_args::LaunchArgs::take_choice)
            .unwrap_or_default();
        let agent_args = first_args.clone().and_then(launch_args::LaunchArgs::later);
        let retuned = named.names_any();
        if launch.is_some() || retuned {
            launch_args::save(&saved, agent_args.as_ref())?;
        }
        let model = named.model.or(model);
        let effort = named.effort.or(effort);
        if retuned {
            store.set_tuning(
                thread,
                model.clone(),
                effort.clone(),
                Some(revival.writer()),
            )?;
        }

        let dir = store.dir().join(thread.to_string());
        let mut start = Start::new(boot, store.activity_limits(), &dir);
        if let Some(error) = unreadable_args {
            start.say(format!(
                "the launch arguments saved for this Thread could not be read ({error}); \
                 its agent started without them"
            ));
        }
        let read_at = ferrite_core::clock::instant();
        let servers = start.announced.mcp_servers().to_vec();
        for input in read_back_inputs(revival.activity_inputs(), servers, read_at) {
            start.activity.apply(input);
        }
        for kept in store.pending_records(thread) {
            start.say(format!(
                "history from before Ferrite last quit could not be saved in the log; \
                 it is kept in {}",
                kept.display()
            ));
        }
        let unheard = start.native_queue.disconnect(provider == Provider::Codex, |ids| {
            crate::providers::prompts_read(provider, resume.as_deref(), ids)
        });
        for text in unheard {
            revival.writer().record_prompt(&text)?;
            start.activity.apply(ActivityInput::Replay(Input::Prompt(text)));
        }
        start.activity.apply(ActivityInput::Connect {
            generation: start.generation,
        });
        store.mark_open(thread)?;
        Ok(Reopened {
            thread,
            revival,
            start,
            read_at: Some(read_at),
            workspace,
            model,
            effort,
            resume,
            agent_args,
            first_args,
        })
    }
}

impl Engine {
    /// Reopen `thread` with no window to watch it, as a Server's launch
    /// does, but read on this thread.
    pub fn revive_unwatched(&mut self, thread: ThreadId) -> Result<(), LoadError> {
        let reopened = self.reopen_later(thread)?.read()?;
        self.take_unwatched(reopened);
        Ok(())
    }

    /// A parked Thread's reopening, to read on another thread
    /// (`Reopen::read`) and take in on this one (`take_unwatched`).
    pub fn reopen_later(&self, thread: ThreadId) -> Result<Reopen, LoadError> {
        self.reopen_with(thread, None)
    }

    /// Take in a Thread read with no window to watch it. Nobody holds any
    /// of its history yet, so none of it goes out (`publish`), and it is
    /// let go to its digest as soon as that is published: a launch holds
    /// only the Threads it is reading.
    pub fn take_unwatched(&mut self, mut reopened: Reopened) {
        reopened.start.activity.settle();
        reopened.read_at = None;
        self.take_in(reopened);
    }

    /// Open a parked Thread with nothing running in it, answering the
    /// arguments its first Session starts with.
    pub(super) fn reopen(
        &mut self,
        thread: ThreadId,
        launch: Option<Launch>,
    ) -> Result<Option<launch_args::LaunchArgs>, LoadError> {
        let reopened = self.reopen_with(thread, launch)?.read()?;
        Ok(self.take_in(reopened))
    }

    fn reopen_with(&self, thread: ThreadId, launch: Option<Launch>) -> Result<Reopen, LoadError> {
        // Reopened while open, a Thread would be replaced whole: its live
        // Session killed mid-turn, the records its log had not taken yet
        // lost, and a second CLI started on the conversation.
        if self.threads.contains_key(&thread) {
            return Err(LoadError::Io(io::Error::other("the Thread is open")));
        }
        Ok(Reopen {
            thread,
            launch,
            store: self.store.clone(),
            boot: self.boot,
            registry: (*self.registry).clone(),
        })
    }

    /// Open the Thread `reopened` read, as its log and the read say it.
    fn take_in(
        &mut self,
        Reopened {
            thread,
            mut revival,
            start,
            read_at,
            workspace,
            model,
            effort,
            resume,
            agent_args,
            first_args,
        }: Reopened,
    ) -> Option<launch_args::LaunchArgs> {
        let writer = revival.take_writer();
        let snapshot = revival.snapshot();
        let mut state = Thread::fresh(
            start,
            None,
            writer,
            snapshot.provider(),
            model,
            effort,
            resume,
            workspace,
            snapshot.session_project_root(),
        );
        state.title = snapshot.title().map(str::to_string);
        state.snooze = snapshot.snooze();
        state.owner = snapshot.owner().cloned();
        state.delegated_from = snapshot.delegated_from().cloned();
        state.cap = snapshot.cap();
        state.pin = snapshot.pin().cloned();
        state.follow(&self.active_accounts);
        state.pr_watch = snapshot.pr_watch().clone();
        state.delegates = snapshot.delegates().clone();
        state.project = snapshot.project_id();
        state.agent_args = agent_args;
        // A switch whose carry never went out (parked before the next
        // prompt) still owes it: the new Provider has heard nothing yet.
        if let Some(handover) = revival.owed_handover() {
            state.carry = Some(carry_digest(handover.from, &handover.exchanges));
        }
        state.prompt_history = PromptHistory::new(snapshot.prompt_texts());
        state.resume_at = snapshot.resume_at();
        state.first_prompt_sent = revival.prompted();
        state.read_back_at = read_at;

        let owes_delivery = state.native_queue.holds_unsent();
        self.threads.insert(thread, state);
        self.note_open(thread);
        // Queued prompts the provider keeps are sent only by a running agent.
        if owes_delivery {
            self.start_or_say(thread, "the queued prompts could not be sent");
        }
        first_args
    }
}

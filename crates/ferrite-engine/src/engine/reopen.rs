//! Reopening a parked Thread (ADR 0018, 0032). The read (its log read from
//! the bounded base, its history replayed, its own files amended and
//! marked open) touches nothing of the Engine's, so it runs on a thread of
//! its own and the Engine only takes the Thread in. Until then the Thread
//! is `opening`: whoever holds the Engine keeps what is asked of it, in
//! order, for when it is open.

use std::sync::mpsc::{Receiver, TryRecvError};

use super::*;
use crate::store::{ResumePoint, Revival};

/// A parked Thread's read, on its own thread.
pub type Reading = Receiver<Result<Reopened, LoadError>>;

/// A parked Thread being read (`Engine::revive`).
pub(super) struct Opening {
    read: Reading,
    /// Whether its Session starts with it.
    starts: bool,
    /// Told once it is taken in, or could not be.
    told: Settles,
    opened: Receipt,
}

/// A parked Thread to reopen (`Engine::reopen_later`).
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
    /// `read`, on a thread of its own.
    pub fn begin(self) -> Reading {
        read_apart(move || self.read())
    }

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
                let bound = PersistedBinding::from_live(&main);
                revival.writer().amend(|facts| facts.workspace = Some(bound))?;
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
            launch_args::save(agent_args.as_ref())
                .and_then(|change| store.documents().unasked().promise(saved, change, Vec::new()))?
                .wait()
                .map_err(io::Error::other)?;
        }
        let model = named.model.or(model);
        let effort = named.effort.or(effort);
        if retuned {
            let tuned = (model.clone(), effort.clone());
            revival
                .writer()
                .amend(|facts| (facts.model, facts.effort) = tuned)?;
        }

        let mut start = Start::new(boot, store.activity_limits(), &store, thread);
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
        if let Some(notice) = start.native_queue.disconnect(provider == Provider::Codex) {
            start.say(notice);
        }
        start.activity.apply(ActivityInput::Connect {
            generation: start.generation,
        });
        store.mark_open(thread)?;
        Ok(Reopened {
            thread,
            revival,
            start,
            workspace,
            model,
            effort,
            resume,
            agent_args,
            first_args,
        })
    }
}

fn read_apart(read: impl FnOnce() -> Result<Reopened, LoadError> + Send + 'static) -> Reading {
    let (told, reopened) = ferrite_core::doorbell::channel();
    std::thread::spawn(move || {
        ferrite_core::spawn::serve_the_operator();
        let _ = told.send(read());
    });
    reopened
}

fn stopped() -> LoadError {
    LoadError::Io(io::Error::other("its read stopped"))
}

impl Reopened {
    pub fn thread(&self) -> ThreadId {
        self.thread
    }
}

impl Engine {
    /// Reopen a parked Thread: its history is replayed from the log into a
    /// fresh Transcript, with nothing running in it (ADR 0032). Its Session
    /// starts when the Thread is used, told where to resume. Whoever asked
    /// is owed that it is open.
    ///
    /// With `launch` (`thread.revive`, ADR 0031) its arguments replace the
    /// saved ones, and its Session carries on `launch.resume`'s
    /// conversation, or starts a new one under the Thread's history when
    /// there is none. The Thread keeps its id, as a Herdr pane does when its
    /// agent is started again. Its Session starts now; one that cannot parks
    /// the Thread again.
    pub fn revive(&mut self, thread: ThreadId, launch: Option<Launch>) -> Result<(), LoadError> {
        let starts = launch.is_some();
        let read = self.reopen_with(thread, launch)?.begin();
        let (told, opened) = Settles::pending();
        let opening = Opening { read, starts, told, opened: opened.clone() };
        self.openings.insert(thread, opening);
        self.store.documents().owe(opened);
        Ok(())
    }

    /// Whether `thread` is being read to open: settled once it is open, or
    /// could not be.
    pub fn opening(&self, thread: ThreadId) -> Option<Receipt> {
        self.openings.get(&thread).map(|opening| opening.opened.clone())
    }

    /// Take in each Thread that is read.
    pub(super) fn settle_openings(&mut self) {
        for (thread, opening) in std::mem::take(&mut self.openings) {
            match opening.read.try_recv() {
                Ok(read) => self.open_read(opening, read),
                Err(TryRecvError::Empty) => {
                    self.openings.insert(thread, opening);
                }
                Err(TryRecvError::Disconnected) => self.open_read(opening, Err(stopped())),
            }
        }
    }

    /// `settle_openings`, waiting for every read.
    pub(super) fn await_openings(&mut self) {
        for (_, opening) in std::mem::take(&mut self.openings) {
            let read = opening.read.recv().unwrap_or_else(|_| Err(stopped()));
            self.open_read(opening, read);
        }
    }

    fn open_read(&mut self, opening: Opening, read: Result<Reopened, LoadError>) {
        let opened = read.map_err(|error| error.to_string()).and_then(|reopened| {
            let thread = reopened.thread;
            let first_args = self.take_in(reopened);
            if !opening.starts {
                return Ok(());
            }
            self.start_session(thread, first_args.as_ref()).or_else(|error| {
                self.park(thread).map_err(|error| error.to_string())?;
                Err(error.to_string())
            })
        });
        opening.told.settle(opened);
    }

    /// Write `source`'s conversation before `prompt` as a new Thread
    /// (`Store::fork`) and read that one to open, on a thread of its own.
    /// The caller has flushed the source's writer and lets nothing more
    /// into its log until this is over.
    pub(super) fn fork_apart(
        &self,
        source: ThreadId,
        prompt: Option<String>,
        native: Option<ResumePoint>,
    ) -> Reading {
        let store = self.store.clone();
        let boot = self.boot;
        let registry = (*self.registry).clone();
        read_apart(move || {
            let thread = store.fork(source, prompt.as_deref(), native.as_ref())?;
            Reopen { thread, launch: None, store, boot, registry }.read()
        })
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
        let thread = reopened.thread;
        self.take_in(reopened);
        self.threads.get_mut(&thread).expect("taken in").read_back_at = None;
    }

    fn reopen_with(&self, thread: ThreadId, launch: Option<Launch>) -> Result<Reopen, LoadError> {
        // Reopened while open, a Thread would be replaced whole: its live
        // Session killed mid-turn, the records its log had not taken yet
        // lost, and a second CLI started on the conversation.
        if self.threads.contains_key(&thread) {
            return Err(LoadError::Io(io::Error::other("the Thread is open")));
        }
        if self.openings.contains_key(&thread) {
            return Err(LoadError::Io(io::Error::other("the Thread is opening")));
        }
        Ok(Reopen {
            thread,
            launch,
            store: self.store.clone(),
            boot: self.boot,
            registry: (*self.registry).clone(),
        })
    }

    /// Open the Thread `reopened` read, as its log and the read say it,
    /// answering the arguments its first Session starts with.
    pub(super) fn take_in(
        &mut self,
        Reopened {
            thread,
            mut revival,
            start,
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
        // It is not let go again for a while.
        state.read_back_at = Some(ferrite_core::clock::instant());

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

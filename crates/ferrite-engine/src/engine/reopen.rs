//! Reopening a parked Thread (ADR 0018, 0032). The read (its log indexed and
//! its newest page read, its own files amended and marked open) touches
//! nothing of the Engine's, so it runs on a thread of its own and the Engine
//! only takes the Thread in. Until then the Thread is `opening`: whoever holds
//! the Engine keeps what is asked of it, in order, for when it is open.

use std::sync::mpsc::{Receiver, TryRecvError};

use super::*;
use crate::store::{LogAt, Reopening, ResumePoint};

pub type Reading = Receiver<Result<Reopened, LoadError>>;

/// A parked Thread being read (`Engine::revive`).
pub(super) struct Opening {
    read: Reading,
    /// Whether its Session starts with it.
    starts: bool,
    /// It is a fork, written first: until it opens nobody lists it.
    forked: bool,
    /// Told once it is taken in, or could not be.
    told: Settles,
}

impl Opening {
    pub(super) fn over(&self) -> Receipt {
        self.told.receipt()
    }

    pub(super) fn listed(&self) -> bool {
        !self.forked
    }
}

/// A parked Thread to reopen (`Engine::reopen_later`).
pub struct Reopen {
    thread: ThreadId,
    /// Its log's one writer: what is changed of the Thread meanwhile goes
    /// through the same log.
    writer: ThreadWriter,
    launch: Option<Launch>,
    store: Store,
    boot: Instant,
    /// The registry as the Engine held it: whose a vanished worktree is.
    registry: ferrite_core::project::Projects,
}

/// A parked Thread read (`Reopen::read`), for the Engine to take in.
pub struct Reopened {
    thread: ThreadId,
    start: Start,
    /// How it goes on with its provider, as its log says it.
    going_on: Reopening,
    agent_args: Option<launch_args::LaunchArgs>,
    /// What its first Session starts with.
    first_args: Option<launch_args::LaunchArgs>,
}

impl Reopen {
    pub fn begin(self) -> Reading {
        read_apart(move || self.read())
    }

    /// Read what the Thread goes on from off its log, with nothing running,
    /// amend what reopening changes, and mark it open.
    pub fn read(self) -> Result<Reopened, LoadError> {
        ferrite_core::disk::pump::waits();
        let Self {
            thread,
            mut writer,
            launch,
            store,
            boot,
            registry,
        } = self;
        store.open_taken(thread, &writer)?;
        let mut pages = store.log_pages(thread, &writer);
        let mut going_on = pages.reopening()?;
        let facts = writer.facts();
        let provider = facts.provider;
        // The board may still remember the Provider from before a handover.
        // Its flags and resume id belong to that Provider alone;
        // keep the Thread's current conversation and saved launch instead.
        let launch = launch.filter(|launch| {
            launch
                .launch_provider
                .is_none_or(|target| target == provider)
        });
        if let Some(launch) = &launch {
            going_on.resume = launch.resume.clone();
        }
        // A worktree the agent made and the Thread followed into is the
        // agent's, not Ferrite's: gone while parked, the Thread goes back
        // to main rather than rebuilding somebody else's tree. Ferrite's
        // own (registered, or pre-registry under the store) are recreated
        // when its Session starts, as ever.
        if let Some(WorkspaceBinding::Worktree { repo, path }) =
            facts.workspace.as_ref().map(PersistedBinding::live)
        {
            if !path.exists()
                && registry.branch_for(&path).is_none()
                && !path.starts_with(store.dir())
            {
                let main = WorkspaceBinding::Main { checkout: repo };
                let bound = PersistedBinding::from_live(&main);
                writer.amend(|facts| facts.workspace = Some(bound))?;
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
            launch_args::change(agent_args.as_ref())
                .and_then(|change| store.documents().unasked().promise(saved, change, Vec::new()))?
                .wait()
                .map_err(io::Error::other)?;
        }
        if retuned {
            writer.amend(|facts| {
                facts.model = named.model.or(facts.model.take());
                facts.effort = named.effort.or(facts.effort.take());
            })?;
        }

        let announced = announced::Announced::open(&store, thread);
        let mut activity = Journaled::new(Reader::open(pages.opening(None)?), boot);
        for input in goes_on(&announced) {
            activity.hear(input, &mut writer);
        }
        let native_queue = queue::Queue::read(
            std::mem::take(&mut going_on.held),
            std::mem::take(&mut going_on.sent),
        );
        let mut start = Start {
            generation: next_generation(),
            activity,
            desk: Desk::new(pages),
            writer,
            native_queue,
            announced,
        };
        if let Some(kept) = store.unread_queue(thread) {
            start.say(format!(
                "the prompts queued before Ferrite was updated could not be read; they are kept in {}",
                kept.display()
            ));
        }
        if let Some(error) = unreadable_args {
            start.say(format!(
                "the launch arguments saved for this Thread could not be read ({error}); \
                 its agent started without them"
            ));
        }
        for kept in store.pending_records(thread) {
            start.say(format!(
                "history from before Ferrite last quit could not be saved in the log; \
                 it is kept in {}",
                kept.display()
            ));
        }
        start.take(ActivityInput::connect(start.generation));
        // Whoever watches it from here on is given its history, and nobody
        // watched it parked.
        start.activity.applied.clear();
        start.activity.reset = false;
        store.mark_open(thread)?;
        Ok(Reopened {
            thread,
            start,
            going_on,
            agent_args,
            first_args,
        })
    }
}

/// What a Thread read off its log hears first: nothing runs in it, and what
/// its last Session announced still stands (ADR 0032).
pub(super) fn goes_on(announced: &announced::Announced) -> impl Iterator<Item = ActivityInput> {
    let at = ferrite_core::clock::instant();
    let servers = announced.mcp_servers().to_vec();
    let announced = (!servers.is_empty())
        .then_some(Input::Event(SessionEvent::McpServers { servers }));
    let inputs = std::iter::once(Input::Revived).chain(announced);
    inputs.map(move |input| ActivityInput::Main { input, at })
}

/// What `read` gives, on a thread of its own: it may wait for the disk.
pub(super) fn read_apart<T: Send + 'static>(read: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (told, over) = ferrite_core::doorbell::channel();
    std::thread::spawn(move || {
        ferrite_core::spawn::serve_the_operator();
        let _ = told.send(read());
    });
    over
}

fn stopped() -> LoadError {
    LoadError::Io(io::Error::other("its read stopped"))
}

impl Engine {
    /// Reopen a parked Thread at the newest page of its log, with nothing
    /// running in it (ADR 0032). Its Session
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
        let opening = Opening { read, starts, forked: false, told };
        self.openings.insert(thread, opening);
        self.store.documents().owe(opened);
        Ok(())
    }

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

    pub(super) fn await_openings(&mut self) {
        ferrite_core::disk::pump::waits();
        for (_, opening) in std::mem::take(&mut self.openings) {
            let read = opening.read.recv().unwrap_or_else(|_| Err(stopped()));
            self.open_read(opening, read);
        }
    }

    fn open_read(&mut self, opening: Opening, read: Result<Reopened, LoadError>) {
        let opened = read.map_err(|error| error.to_string()).and_then(|reopened| {
            let thread = reopened.thread;
            let first_args = self.take_in(reopened).map_err(|error| error.to_string())?;
            if !opening.starts {
                return Ok(());
            }
            self.start_session(thread, first_args.as_ref()).or_else(|error| {
                self.park(thread).map_err(|error| error.to_string())?;
                Err(error.to_string())
            })
        });
        if opening.forked && opened.is_err() {
            // It may be on disk all the same: from here on it is parked.
            self.parked_listing.moved();
        }
        opening.told.settle(opened);
    }

    /// Write `source`'s conversation before `prompt` as a new Thread
    /// (`Store::write_fork`) and read that one to open, on a thread of its
    /// own. It is `opening` from here on, though the disk may not have it
    /// yet: the fork, and the receipt of its opening.
    pub(super) fn fork_apart(
        &mut self,
        source: LogAt,
        prompt: Option<String>,
        native: Option<ResumePoint>,
        said: impl FnOnce(&Store, ThreadId) + Send + 'static,
    ) -> io::Result<(ThreadId, Receipt)> {
        let minted = self.store.mint()?;
        let thread = minted.0;
        let store = self.store.clone();
        let boot = self.boot;
        let registry = (*self.registry).clone();
        let read = read_apart(move || {
            store.write_fork(minted, source, prompt.as_deref(), native.as_ref())?;
            said(&store, thread);
            let writer = store.take(thread)?;
            Reopen { thread, writer, launch: None, store, boot, registry }.read()
        });
        let (told, opened) = Settles::pending();
        self.openings.insert(thread, Opening { read, starts: false, forked: true, told });
        Ok((thread, opened))
    }

    /// A parked Thread's reopening, to read on another thread
    /// (`Reopen::read`) and take in on this one (`take_unwatched`).
    pub fn reopen_later(&self, thread: ThreadId) -> Result<Reopen, LoadError> {
        self.reopen_with(thread, None)
    }

    /// Take in a Thread read with no window to watch it: what was read of its
    /// log is let go here, and the rest, to its digest, as soon as that is
    /// published. A launch holds only the Threads it is reading.
    pub fn take_unwatched(&mut self, reopened: Reopened) -> Result<(), LoadError> {
        let thread = reopened.thread;
        self.take_in(reopened)?;
        let state = self.threads.get_mut(&thread).expect("taken in");
        state.read_back_at = None;
        state.desk.let_go_unused(Duration::ZERO);
        Ok(())
    }

    fn reopen_with(&self, thread: ThreadId, launch: Option<Launch>) -> Result<Reopen, LoadError> {
        self.refuse_open(thread)?;
        if self.waits_for(thread).is_some() {
            return Err(LoadError::Io(io::Error::other("the Thread is opening, or its worktree is going")));
        }
        Ok(Reopen {
            thread,
            writer: self.store.take(thread)?,
            launch,
            store: self.store.clone(),
            boot: self.boot,
            registry: (*self.registry).clone(),
        })
    }

    /// Reopened while open, a Thread would be replaced whole: its live
    /// Session killed mid-turn, the records its log had not taken yet lost,
    /// and a second CLI started on the conversation.
    fn refuse_open(&self, thread: ThreadId) -> Result<(), LoadError> {
        match self.threads.contains_key(&thread) {
            true => Err(LoadError::Io(io::Error::other("the Thread is open"))),
            false => Ok(()),
        }
    }

    /// Open the Thread `reopened` read, as its log and the read say it,
    /// answering the arguments its first Session starts with. Refused when
    /// it opened meanwhile.
    pub(super) fn take_in(
        &mut self,
        Reopened {
            thread,
            start,
            going_on,
            agent_args,
            first_args,
        }: Reopened,
    ) -> Result<Option<launch_args::LaunchArgs>, LoadError> {
        self.refuse_open(thread)?;
        let mut state = Thread::fresh(start, None, going_on.resume);
        state.follow(&self.active_accounts);
        state.agent_args = agent_args;
        // A switch whose carry never went out (parked before the next
        // prompt) still owes it: the new Provider has heard nothing yet.
        let owed = going_on.owed.as_ref();
        state.carry = owed.map(|switch| carry_digest(switch.from, &switch.exchanges));
        state.prompt_history = PromptHistory::new(going_on.prompts);
        state.resume_at = going_on.resume_at;
        state.first_prompt_sent = going_on.prompted;
        // It is not let go again for a while.
        state.read_back_at = Some(ferrite_core::clock::instant());

        let asks = state.native_queue.next_session_says(&state.goes_on_as());
        // One that watched its earlier life has not all of this one.
        self.published.entry(thread).or_default().seq += 1;
        self.threads.insert(thread, state);
        self.note_open(thread);
        // Only a running agent says which it still has, and sends those.
        let starts = asks && self.start_or_say(thread, "the queued prompts could not be sent");
        let state = self.threads.get_mut(&thread).expect("inserted");
        if asks && !starts {
            state.settle_unasked();
        }
        state.ask_what_was_read();
        Ok(first_args)
    }
}

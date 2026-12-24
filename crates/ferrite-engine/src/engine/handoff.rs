//! A restart that keeps every open Thread running: the Engine frozen whole
//! and continued by the Engine of the Server that replaces this one, on the
//! same Store (`Engine::try_continue`), or by this one when the restart
//! fails (`Engine::thaw`). No window can tell: the boot, each Thread's
//! `seq` and generation, every Decision's handle and every record of its
//! log go on as they were.
//!
//! Frozen (`Engine::freeze`), each open Thread's Sessions stop where they
//! stand, their providers running on; what they had sent is taken as the
//! pump takes it (`events`), so its log holds every record; and the Thread
//! is carried as that log and what it holds beside it: what of its Activity
//! the log does not say (`ActivityRuntime`) and its live state
//! (`ThreadLive`). The Engine that continues it opens the log, which ends
//! where it froze, takes the live state up, and thaws the Sessions. It
//! publishes nothing of that: what it publishes next follows the last `seq`
//! its windows saw.
//!
//! The two Engines may be of two builds, so what is written down is data
//! from outside to the one that reads it. It is read whole
//! (`EngineHandoff::check`) before any process it hands over is touched. A
//! field a build adds is one an older build's hand-off lacks: it is optional,
//! and what it says is read off the log where it is absent. Nothing in it says
//! where in the log something stands, for a build that rewrites an older log
//! moves that.
//!
//! A Thread that cannot be frozen now (`Unfreezable`) is left out of the
//! hand-off and ended within the freeze, its Sessions as ones whose
//! provider ended, before the boot is copied for the Engine that continues
//! it. That Engine reopens it, as any restart does; should the restart
//! fail, it stays ended here, and starts again when next used.

use serde::{Deserialize, Serialize};

use super::*;
use crate::providers::handoff::{Held, ProcessHandoff, SessionHandoff, Transferred};
use crate::store::{LogPages, Reopening, ResumePoint};
use ferrite_core::activity::{ActivityRuntime, Live};
use ferrite_core::endpoint::GivenBack;
use ferrite_core::thread_log::Went;
use std::collections::VecDeque;
use std::thread::JoinHandle;

/// What a restart that is pending refuses with (`hold_for_restart`).
pub(super) const RESTARTING: &str = "Ferrite is restarting; try again in a moment";

/// Whoever gave the Engine Sessions it did not start: a managed
/// Subagent's on another machine (`start_managed_subagent`), which only
/// they can reach. They thaw each such Session's hand-off, and end every
/// hand-off the Engine does not thaw, theirs or not.
pub trait Given {
    /// The Session `handoff` froze, going on. Refused, what the hand-off
    /// holds is ended.
    fn thaw(&mut self, handoff: SessionHandoff) -> io::Result<Box<dyn Session>>;

    /// End what `handoff` holds: nothing will thaw it.
    fn end(&mut self, handoff: SessionHandoff);
}

/// Until whoever gives the Engine Sessions says how to thaw them
/// (`thaw_given_with`), none it was given can go on, and a hand-off ends
/// its process alone.
pub(super) struct RefuseGiven;

impl Given for RefuseGiven {
    fn thaw(&mut self, handoff: SessionHandoff) -> io::Result<Box<dyn Session>> {
        handoff.end();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "nothing here can take this Session over",
        ))
    }

    fn end(&mut self, handoff: SessionHandoff) {
        handoff.end();
    }
}

/// What makes this boot this boot. The Engine that continues it answers to
/// the same `boot_id`, so a window keeps its mirrors and resumes each
/// Thread after the last `seq` it saw.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootIdentity {
    boot_id: String,
    /// The zero of every `at_ms` published: carried, the clocks of turns
    /// and tools run on.
    #[serde(with = "ferrite_core::clock::carried")]
    boot: Instant,
    /// The shared state's last revision: what follows counts on from it.
    revision: u64,
    /// The next generation to give: no Session of this boot is given one
    /// twice, so no Decision handle names two.
    next_generation: u64,
}

/// The Engine, frozen (`Engine::freeze`): one hand-off per open Thread it
/// could freeze, in the order they opened. Held, as `freeze` makes it, it
/// thaws here; transferred into the Server that replaces this one, it is
/// written down and continued there.
#[derive(Serialize, Deserialize)]
pub struct EngineHandoff<H = Held> {
    boot: BootIdentity,
    /// The boot's Notices, whose ids a window keeps a watermark against,
    /// and the Decisions waiting on the operator.
    notifications: Notifications,
    /// The boot's count of Attention changes, which an API reader compares
    /// across looks.
    attention: windows::AttentionCount,
    threads: Vec<ThreadHandoff<H>>,
    /// The Sessions it started outside any Thread for whoever runs it
    /// (`spawn_ephemeral_session`), frozen by that one and carried here,
    /// by the id it knows each by, for it to take back
    /// (`carry_ephemeral`, `take_ephemeral`, `thaw_ephemeral_session`).
    #[serde(default = "Vec::new")]
    ephemeral: Vec<(String, SessionHandoff<H>)>,
    /// Each provider's active account as it froze, so a Subagent thaws on
    /// what it ran on before the Server tells the Engine its accounts.
    #[serde(default)]
    active_accounts: ActiveAccounts,
}

/// One open Thread, frozen: what its log does not hold, and its Sessions.
#[derive(Serialize, Deserialize)]
pub struct ThreadHandoff<H = Held> {
    thread: ThreadId,
    /// Its `Carried`, written down as it froze: a Thread holding anything
    /// with no JSON is left out of the hand-off, and no other.
    carried: serde_json::Value,
    /// Said by a Server up to schema 20: its turn was stopped while it was
    /// frozen, and what Codex had queued is still to go out again.
    #[serde(default, skip_serializing)]
    resend: bool,
    session: Option<SessionHandoff<H>>,
    /// Each managed Subagent's Session, by the Subagent's id.
    subagents: Vec<(String, SessionHandoff<H>)>,
}

/// What a frozen Thread holds beside its log and its Sessions.
#[derive(Serialize, Deserialize)]
struct Carried {
    /// Its Session's generation: a Decision asked under it is answered
    /// under it.
    generation: u64,
    /// What its windows were last told. What follows counts on from its
    /// `seq`, and a state or digest they hold already is not told again.
    published: Published,
    /// What its Activity holds that its log does not. `None`: the Activity
    /// was let go to its digest, and is read back from the log when next
    /// used, there as here.
    runtime: Option<ActivityRuntime>,
    live: ThreadLive,
}

/// What a Thread holds beside its log and its Activity, as it stood when
/// frozen. Everything else of it is the log's, read back from it, or
/// starts as on any Thread with nothing under way, which `Unfreezable`
/// ensures it was: no Session starting or being replaced, no change
/// waiting on its provider, no rewind, no history being read.
#[derive(Serialize, Deserialize)]
struct ThreadLive {
    resume_lost: bool,
    history_errors: HashMap<AgentKey, String>,
    wake_waiting: bool,
    /// What a Server up to schema 20 kept beside its queue.
    #[serde(default, skip_serializing)]
    awaiting: Vec<queue::Held>,
    woken: bool,
    #[serde(with = "ferrite_core::clock::carried::option")]
    settled_at: Option<Instant>,
    scheduled_work: bool,
    held: bool,
    #[serde(with = "ferrite_core::clock::carried::option")]
    read_back_at: Option<Instant>,
    native_queue: queue::Carried,
    resume: Option<String>,
    /// An earlier Server does not say.
    #[serde(default)]
    resume_said: bool,
    /// Its log says it too, but only one read whole. Absent from a Server
    /// that kept its Threads whole.
    #[serde(default)]
    recalled: Option<Recalled>,
    branch: Option<String>,
    follow: Following,
    preface_pending: bool,
    carry: Option<String>,
    first_prompt_sent: bool,
    titling: titles::Titling,
    suggestion: Option<String>,
    suggestion_revision: u64,
    agent_args: Option<launch_args::LaunchArgs>,
    /// The managed Subagents' records, their Sessions handed over beside
    /// them. Written down here, since a Session does not clone.
    managed_subagents: serde_json::Value,
    next_subagent: u64,
    /// The Subject its window shows, when not Main.
    visible_subject: Option<Subject>,
    /// Its CLI was replaced on disk: its Session ends once at rest.
    stale: bool,
    /// The account its Session runs on (ADR 0055). Absent from a Server
    /// before accounts: the CLI's own sign-in.
    #[serde(default)]
    account: ferrite_core::account::Account,
}

/// What a Thread goes on from that its log says from its first line on.
#[derive(Serialize, Deserialize)]
struct Recalled {
    /// The operator's prompts.
    prompts: Vec<String>,
    resume_at: Option<ResumePoint>,
    /// Which prompts the log holds, and where it says each is.
    held: Vec<(String, Went)>,
}

/// Why an open Thread cannot be frozen now. Each passes (`passes`) but a
/// Session that is never handed over or cannot go on: a restart waits for
/// it, holding back anything new (`Engine::hold_for_restart`).
#[derive(Debug)]
pub enum Unfreezable {
    /// Its Session, or a managed Subagent's, is still starting.
    Starting,
    /// Its agent is being replaced: a Handover, a fresh conversation.
    Replacing,
    /// A model or effort change waits on its provider.
    Tuning,
    /// A rewind or a fork waits on its agent.
    Rewinding,
    /// It is being started from a Draft's first prompt.
    Bootstrapping,
    /// A Subagent's history is being read back from its log.
    ReadingHistory,
    /// A control or a file search waits for its Session: neither can be
    /// written down.
    Asking,
    /// Its log cannot take what it holds.
    Store(String),
    /// What it holds beside its log cannot be written down: found as the
    /// freeze writes it, so never waited for.
    Record(String),
    /// A Session would not be frozen now (`Session::freezable`).
    Session(io::Error),
}

impl Unfreezable {
    /// Whether waiting may clear it.
    pub fn passes(&self) -> bool {
        match self {
            Unfreezable::Session(error) => error.kind() == io::ErrorKind::WouldBlock,
            _ => true,
        }
    }
}

impl std::fmt::Display for Unfreezable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unfreezable::Starting => write!(f, "its agent is still starting"),
            Unfreezable::Replacing => write!(f, "its agent is being replaced"),
            Unfreezable::Tuning => write!(f, "a model or effort change waits on its agent"),
            Unfreezable::Rewinding => write!(f, "a rewind or fork waits on its agent"),
            Unfreezable::Bootstrapping => write!(f, "its first prompt is being sent"),
            Unfreezable::ReadingHistory => write!(f, "a Subagent's history is being read"),
            Unfreezable::Asking => write!(f, "a control or file search waits on its agent"),
            Unfreezable::Store(error) => write!(f, "its history cannot be saved: {error}"),
            Unfreezable::Record(error) => write!(f, "what it holds cannot be written down: {error}"),
            Unfreezable::Session(error) => write!(f, "its agent cannot be handed over: {error}"),
        }
    }
}

/// What `Engine::freeze` made: the hand-off, and each open Thread left out
/// of it and ended, with why.
pub struct Frozen {
    pub handoff: EngineHandoff,
    pub left: Vec<(ThreadId, Unfreezable)>,
}

/// A Session that would not thaw. It ended as one whose provider died
/// does, its Thread open without it, to start another when next used.
#[derive(Debug)]
pub struct ThawFailure {
    pub thread: ThreadId,
    /// The managed Subagent it served; `None`, the Thread's own.
    pub subagent: Option<String>,
    pub error: io::Error,
}

/// A Thread's Sessions as a freeze took them: each one's hand-off.
#[derive(Default)]
struct Taken {
    main: Option<SessionHandoff>,
    subagents: Vec<(String, SessionHandoff)>,
}

impl Taken {
    /// End every Session it holds, through `given`: nothing will thaw
    /// them. A hand-off dropped ends its process only on Windows, as the
    /// last handle to its job closes; on Unix it would run on, owned by
    /// nothing.
    fn end(self, given: &mut dyn Given) {
        let subagents = self.subagents.into_iter().map(|(_, session)| session);
        for session in self.main.into_iter().chain(subagents) {
            given.end(session);
        }
    }
}

/// A Session that refused its freeze, and why.
struct Refused {
    /// The managed Subagent it serves; `None`, the Thread's own.
    subagent: Option<String>,
    error: io::Error,
}

impl Refused {
    /// Whether it ran on (`Session::freeze`): otherwise it cannot go on.
    fn ran_on(&self) -> bool {
        matches!(
            self.error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Unsupported
        )
    }
}

/// A hand-off whose log is being opened (`ThreadHandoff::open_log`).
struct OpenedHandoff {
    thread: ThreadId,
    /// `ThreadHandoff::resend`.
    resend: bool,
    taken: Taken,
    read: Result<(Carried, JoinHandle<Result<OpenedLog, LoadError>>), LoadError>,
}

/// A Thread's log, its one writer, and the Thread as it was where the log
/// ended when it froze.
struct OpenedLog {
    writer: ThreadWriter,
    pages: LogPages,
    reader: Reader,
    recalled: Recalled,
}

impl ThreadHandoff {
    fn open_log(self, store: &Store) -> OpenedHandoff {
        let Self { thread, carried, resend, session, subagents } = self;
        let taken = Taken { main: session, subagents };
        let store = store.clone();
        let read = serde_json::from_value(carried).map_err(unread).map(|mut carried: Carried| {
            let (runtime, recalled) = (carried.runtime.take(), carried.live.recalled.take());
            let log = std::thread::spawn(move || OpenedLog::read(&store, thread, runtime, recalled));
            (carried, log)
        });
        OpenedHandoff { thread, resend, taken, read }
    }
}

impl OpenedLog {
    fn read(
        store: &Store,
        thread: ThreadId,
        runtime: Option<ActivityRuntime>,
        recalled: Option<Recalled>,
    ) -> Result<Self, LoadError> {
        let writer = store.take(thread)?;
        store.open_taken(thread, &writer)?;
        let mut pages = store.log_pages(thread, &writer);
        let recalled = match recalled {
            Some(recalled) => recalled,
            None => {
                let Reopening { prompts, resume_at, held, .. } = pages.reopening()?;
                let held = held.into_iter().map(|held| (held.id, held.went)).collect();
                Recalled { prompts, resume_at, held }
            }
        };
        let end = writer.end();
        let reader = match runtime {
            Some(runtime) => Reader::open(pages.opening(Some(Live::new(runtime, end)))?),
            None => Reader::starting(end),
        };
        Ok(Self { writer, pages, reader, recalled })
    }
}

/// A part of a hand-off that does not read here.
fn unread(error: serde_json::Error) -> LoadError {
    LoadError::Io(io::Error::other(error))
}

impl Engine {
    /// A restart is pending, or no longer is. While it is, nothing starts
    /// that would keep a Thread from being frozen: a Session, a Handover, a
    /// model or effort change, a rewind or fork, a Draft's Thread, a
    /// managed Subagent, a watchdog's replacement. Each is refused in words
    /// (`RESTARTING`). No snoozed Thread wakes and no title is written: the
    /// Engine that follows does both. A Thread whose Session runs takes its
    /// prompts as ever.
    pub fn hold_for_restart(&mut self, pending: bool) {
        self.restarting = pending;
    }

    /// Thaw each Session this Engine was given rather than started
    /// through `given`: `start_managed_subagent`'s on another machine,
    /// after a restart that failed or in the Engine that continues it.
    /// Each hand-off it does not thaw ends through `given` too.
    pub fn thaw_given_with(&mut self, given: Box<dyn Given>) {
        self.given = given;
    }

    /// `RESTARTING`, while a restart is pending.
    pub(super) fn refuse_while_restarting(&self) -> io::Result<()> {
        if self.restarting {
            return Err(io::Error::other(RESTARTING));
        }
        Ok(())
    }

    /// Each open Thread that cannot be frozen now, and why.
    pub fn unfreezable(&self) -> Vec<(ThreadId, Unfreezable)> {
        self.open
            .iter()
            .filter_map(|&id| Some((id, self.unfreezable_thread(id)?)))
            .collect()
    }

    fn unfreezable_thread(&self, id: ThreadId) -> Option<Unfreezable> {
        let thread = self.threads.get(&id)?;
        let subagents = thread
            .managed_subagents
            .values()
            .filter_map(|managed| managed.session.as_ref());
        let sessions: Vec<_> = thread.session.iter().chain(subagents).collect();
        let why = if self.bootstraps.contains_key(&id) {
            Unfreezable::Bootstrapping
        } else if thread.replacement.is_some() {
            Unfreezable::Replacing
        } else if thread.reserved_worktree.is_some()
            || sessions.iter().any(|session| session.is_starting())
        {
            Unfreezable::Starting
        } else if thread.tuning.is_some() {
            Unfreezable::Tuning
        } else if thread.rewinding.is_some() {
            Unfreezable::Rewinding
        } else if !thread.history.is_empty() {
            Unfreezable::ReadingHistory
        } else if thread.awaiting.asks() {
            Unfreezable::Asking
        } else if let Some(error) = thread.writer.failure().or(thread.store_error.clone()) {
            Unfreezable::Store(error)
        } else {
            let refusal = sessions
                .iter()
                .filter_map(|session| session.session()?.freezable().err())
                .next()?;
            Unfreezable::Session(refusal)
        };
        Some(why)
    }

    /// Freeze the Engine for a restart, holding back anything new
    /// (`hold_for_restart`): every open Thread that can be frozen now
    /// stops its Sessions, takes what they had sent, writes its log and is
    /// handed over; the rest are left out and end here (`end_left_out`),
    /// before the boot is copied into the hand-off, so the boot that goes
    /// on holds their ending. What the Sessions sent goes out to the
    /// windows as ever (`take_messages`).
    ///
    /// Afterwards the Engine only thaws the hand-off (`thaw`), when the
    /// restart fails, or halts: a frozen Thread keeps its stopped Sessions,
    /// which end nothing when dropped. A Thread left out stays ended.
    pub fn freeze(&mut self) -> Frozen {
        self.restarting = true;
        self.end_usage_reads();
        let mut left = Vec::new();
        let mut frozen = Vec::new();
        for id in self.open.clone() {
            match self.unfreezable_thread(id) {
                Some(why) => left.push((id, why)),
                None => frozen.push((id, self.freeze_sessions(id))),
            }
        }
        let mut carrying = Vec::new();
        for (id, (mut taken, refused)) in frozen {
            let kept = self.drain_frozen(id, &mut taken);
            if let Some(refused) = refused {
                self.take_back(id, taken);
                if !refused.ran_on() {
                    self.end_session_frozen(id, refused.subagent.as_deref(), &refused.error);
                }
                left.push((id, Unfreezable::Session(refused.error)));
            } else if let Some(why) = kept {
                self.take_back(id, taken);
                left.push((id, why));
            } else {
                carrying.push((id, taken));
            }
        }
        self.publish();
        let mut threads = Vec::new();
        for (id, taken) in carrying {
            match self.carry(id, taken) {
                Ok(handoff) => threads.push(handoff),
                Err((taken, why)) => {
                    self.take_back(id, taken);
                    left.push((id, why));
                }
            }
        }
        for (id, _) in &left {
            self.end_left_out(*id);
        }
        // What they sent last and that each closed, and the Notices they
        // raised: the boot's, before it is copied.
        self.publish();
        ferrite_core::log!(
            "restarting: {} threads handed over, {} left out and ended",
            threads.len(),
            left.len()
        );
        Frozen {
            handoff: EngineHandoff {
                boot: self.boot_identity(),
                notifications: self.notifications.clone(),
                attention: self.attention_count.clone(),
                threads,
                ephemeral: Vec::new(),
                active_accounts: self.active_accounts.clone(),
            },
            left,
        }
    }

    /// End `id`, which the freeze leaves out, as a restart that hands
    /// nothing over ends it: what its Sessions sent last is taken as ever,
    /// its managed Subagents stop, interrupted, as a park stops them, and
    /// its Session ends inside its turn, which reads as interrupted, as its
    /// log reads back (`Input::Revived`). A replacement under way ends with
    /// it. A Draft's first send under way is refused, as a park refuses it:
    /// its Thread goes, and the Draft keeps its prompt.
    fn end_left_out(&mut self, id: ThreadId) {
        if let Some(pending) = self.bootstraps.remove(&id) {
            if let Err(error) = self.rollback_bootstrap(id) {
                ferrite_core::log!("thread {id}: its first send was not taken back: {error}");
            }
            self.bootstrap_results.push(BootstrapResult {
                draft: pending.draft,
                prompt: pending.prompt,
                result: Err(io::Error::new(io::ErrorKind::Interrupted, RESTARTING)),
            });
            return;
        }
        let Some(thread) = self.threads.get_mut(&id) else {
            return;
        };
        thread.replacement = None;
        self.drain_frozen(id, &mut Taken::default());
        self.stop_all_managed_subagents(id, GivenBack::Ended);
        self.published.entry(id).or_default().digest_owed = true;
        let thread = self.threads.get_mut(&id).expect("an open Thread");
        if thread.session.is_some() {
            thread.apply(Input::Revived);
            thread.session_closed(&mut PaneUpdate::new(id));
            self.visible_subjects.remove(&id);
        }
    }

    /// Freeze `id`'s Session and each of its managed Subagents', stopping
    /// at the first that refuses. What froze is taken either way.
    fn freeze_sessions(&mut self, id: ThreadId) -> (Taken, Option<Refused>) {
        let thread = self.threads.get_mut(&id).expect("an open Thread");
        let mut taken = Taken::default();
        if let Some(session) = thread.session.as_mut().and_then(SessionLifecycle::session_mut) {
            match session.freeze() {
                Ok(handoff) => taken.main = Some(handoff),
                Err(error) => {
                    let refused = Refused {
                        subagent: None,
                        error,
                    };
                    return (taken, Some(refused));
                }
            }
        }
        for (sub_id, managed) in &mut thread.managed_subagents {
            let Some(session) = managed.session.as_mut().and_then(SessionLifecycle::session_mut)
            else {
                continue;
            };
            match session.freeze() {
                Ok(handoff) => taken.subagents.push((sub_id.clone(), handoff)),
                Err(error) => {
                    let refused = Refused {
                        subagent: Some(sub_id.clone()),
                        error,
                    };
                    return (taken, Some(refused));
                }
            }
        }
        (taken, None)
    }

    /// Take what `id`'s Session and each of its managed Subagents' had
    /// sent, frozen or not, as the pump takes it: into its Activity, its
    /// log and the inputs its windows are sent. A frozen Session that said
    /// it ended hands nothing over, its process ended.
    /// Answers what keeps the Thread from being carried after all: a log
    /// that would not take it, or a history to read back.
    fn drain_frozen(&mut self, id: ThreadId, taken: &mut Taken) -> Option<Unfreezable> {
        let now = ferrite_core::clock::instant();
        let mut update = PaneUpdate::new(id);
        let mut heard = events::Heard::default();
        let mut reloads = Vec::new();
        let thread = self.threads.get_mut(&id).expect("an open Thread");
        // The managed Subagents first, as the pump takes them.
        let mut subagents_heard = false;
        for sub_id in &in_session(thread) {
            while let Some(event) = thread
                .managed_subagents
                .get(sub_id)
                .and_then(|managed| managed.session.as_ref())
                .and_then(SessionLifecycle::session)
                .and_then(|session| session.events().try_recv().ok())
            {
                subagents::handle_managed_event(thread, sub_id, event, now, &mut update);
                thread.state_changed = true;
                subagents_heard = true;
            }
        }
        let mut hearing = events::Hearing {
            limit_cache: &mut self.limit_cache,
            allowance_thresholds: &self.allowance_thresholds,
            allowance_warnings: &mut self.allowance_warnings,
            model_cache: &mut self.model_cache,
            models_changed: &mut self.models_changed,
            most_children: self.store.activity_limits().max_children,
            history_reloads: &mut reloads,
        };
        while let Some(event) = thread
            .session
            .as_ref()
            .and_then(SessionLifecycle::session)
            .and_then(|session| session.events().try_recv().ok())
        {
            hearing.take(id, thread, event, &mut update, &mut heard);
        }
        let (running, ended): (Vec<_>, Vec<_>) = std::mem::take(&mut taken.subagents)
            .into_iter()
            .partition(|(sub_id, _)| {
                thread
                    .managed_subagents
                    .get(sub_id)
                    .is_some_and(|managed| managed.session.is_some())
            });
        taken.subagents = running;
        for (_, session) in ended {
            self.given.end(session);
        }
        if heard.closed {
            thread.session_closed(&mut update);
            if let Some(main) = taken.main.take() {
                self.given.end(main);
            }
        }
        if thread.held {
            self.notifications.observe(
                id,
                Frame {
                    activity: thread.activity.view(),
                    settled: heard.settled,
                    resumed: thread.native_queue.pending(),
                    delegated: thread.delegates.holding(),
                },
                now,
            );
        }
        if heard.turn_ended {
            if thread.provider == Provider::Claude {
                thread.invalidate_suggestion();
            }
            thread
                .writer
                .note_subagents(thread.activity.view().children().len());
        }
        thread.heed_store();
        let kept = match &thread.store_error {
            Some(error) => Some(Unfreezable::Store(error.clone())),
            None => (!reloads.is_empty()).then_some(Unfreezable::ReadingHistory),
        };
        if heard.closed {
            self.visible_subjects.remove(&id);
        }
        if subagents_heard {
            self.published.entry(id).or_default().digest_owed = true;
        }
        if heard.turn_ended {
            self.request_suggestion(id);
        }
        for (thread, subject) in reloads {
            if let Err(error) = self.ensure_subject_history(thread, &subject) {
                if let (Some(state), Subject::Subagent(key)) =
                    (self.threads.get_mut(&thread), subject)
                {
                    state.history_errors.insert(key, error.to_string());
                }
            }
        }
        kept
    }

    /// The hand-off of `id`, its log written: what it holds beside the log,
    /// written down, and its Sessions'. Refused, `taken` comes back to be
    /// thawed here.
    fn carry(
        &mut self,
        id: ThreadId,
        taken: Taken,
    ) -> Result<ThreadHandoff, (Taken, Unfreezable)> {
        let thread = self.threads.get_mut(&id).expect("an open Thread");
        thread.native_queue.log(&mut thread.writer);
        // It may wait for the disk: no window is served any more.
        if let Err(error) = thread.writer.write_now() {
            thread.heed_store();
            return Err((taken, Unfreezable::Store(error.to_string())));
        }
        let thread = &self.threads[&id];
        // A path that is not Unicode, wherever the Thread holds one, has no
        // JSON.
        let carried = serde_json::to_value(&thread.managed_subagents).and_then(|managed_subagents| {
            serde_json::to_value(Carried {
                generation: thread.generation,
                published: self.published.get(&id).cloned().unwrap_or_default(),
                runtime: thread.held.then(|| thread.activity.runtime()),
                live: self.thread_live(id, managed_subagents),
            })
        });
        match carried {
            Ok(carried) => Ok(ThreadHandoff {
                thread: id,
                carried,
                resend: false,
                session: taken.main,
                subagents: taken.subagents,
            }),
            Err(error) => Err((taken, Unfreezable::Record(error.to_string()))),
        }
    }

    /// What the open Thread `id` holds beside its log and its Activity,
    /// its managed Subagents' records written down already.
    fn thread_live(&self, id: ThreadId, managed_subagents: serde_json::Value) -> ThreadLive {
        let thread = &self.threads[&id];
        ThreadLive {
            resume_lost: thread.resume_lost,
            history_errors: thread.history_errors.clone(),
            wake_waiting: thread.wake_waiting,
            awaiting: Vec::new(),
            woken: thread.woken,
            settled_at: thread.settled_at,
            scheduled_work: thread.scheduled_work,
            held: thread.held,
            read_back_at: thread.read_back_at,
            native_queue: queue::Carried::Now(thread.native_queue.clone()),
            resume: thread.resume.clone(),
            resume_said: thread.resume_said,
            recalled: Some(Recalled {
                prompts: thread.prompt_history.entries().to_vec(),
                resume_at: thread.resume_at.clone(),
                held: thread.native_queue.held_in_the_log(),
            }),
            branch: thread.branch.clone(),
            follow: thread.follow.clone(),
            preface_pending: thread.preface_pending,
            carry: thread.carry.clone(),
            first_prompt_sent: thread.first_prompt_sent,
            titling: thread.titling.clone(),
            suggestion: thread.suggestion.clone(),
            suggestion_revision: thread.suggestion_revision,
            agent_args: thread.agent_args.clone(),
            managed_subagents,
            next_subagent: thread.next_subagent,
            visible_subject: self.visible_subjects.get(&id).cloned(),
            stale: self.stale_sessions.contains(&id),
            account: thread.account.clone(),
        }
    }

    /// Continue here after a restart that failed: each Thread `freeze`
    /// handed over takes its Sessions back, thawed around the processes
    /// that ran on, and new work may start again. Answers each Session
    /// that would not thaw.
    pub fn thaw(&mut self, handoff: EngineHandoff) -> Vec<ThawFailure> {
        let mut failures = Vec::new();
        for thread in handoff.threads {
            let taken = Taken {
                main: thread.session,
                subagents: thread.subagents,
            };
            failures.extend(self.take_back(thread.thread, taken));
        }
        self.restarting = false;
        failures
    }

    /// Continue, in the Server that replaced the one that froze it, the
    /// Engine `handoff` holds, on the same Store: the same boot, and each
    /// Thread it carries as it was, built from its log and what it held
    /// beside it, its Sessions thawed. Nothing of that is published.
    /// Answers each Session that would not thaw; a Thread whose log would
    /// not read back is reopened as any restart reopens it, its Sessions'
    /// processes ended. Should no Engine open at all, every process the
    /// hand-off holds is ended.
    /// A Session it was given thaws through `given` (`thaw_given_with`).
    pub fn try_continue(
        store: Store,
        spawner: Box<dyn Spawner>,
        given: Box<dyn Given>,
        handoff: EngineHandoff,
    ) -> io::Result<(Self, Vec<ThawFailure>)> {
        let mut engine = match Self::try_new(store, spawner) {
            Ok(engine) => engine,
            Err(error) => {
                handoff.end();
                return Err(error);
            }
        };
        engine.thaw_given_with(given);
        let EngineHandoff {
            boot,
            notifications,
            attention,
            threads,
            ephemeral,
            active_accounts,
        } = handoff;
        engine.active_accounts = active_accounts;
        // Whoever runs this Engine took its own out (`take_ephemeral`):
        // one left has no one to go to.
        for (_, session) in ephemeral {
            engine.given.end(session);
        }
        engine.boot = boot.boot;
        engine.boot_id = boot.boot_id;
        engine.revision = boot.revision;
        engine.notifications = notifications;
        engine.attention_count = attention;
        NEXT_GENERATION.fetch_max(boot.next_generation, Ordering::Relaxed);
        let mut failures = Vec::new();
        // Each log is read on a thread of its own, as many at once as there
        // are cores: the windows wait.
        let at_once = std::thread::available_parallelism().map_or(1, usize::from);
        let store = engine.store.clone();
        let mut threads = threads.into_iter().map(|handoff| handoff.open_log(&store));
        let mut opening = VecDeque::new();
        loop {
            opening.extend(threads.by_ref().take(at_once - opening.len()));
            let Some(handoff) = opening.pop_front() else {
                break;
            };
            let id = handoff.thread;
            match engine.take_over(handoff) {
                Ok(taken) => failures.extend(engine.take_back(id, taken)),
                Err(error) => {
                    ferrite_core::log!("thread {id}: not taken over, reopened: {error}");
                    let read = engine.reopen_later(id).and_then(reopen::Reopen::read);
                    if let Err(error) = read.and_then(|reopened| engine.take_in(reopened)) {
                        ferrite_core::log!("thread {id}: could not be reopened: {error}");
                    }
                    failures.push(ThawFailure {
                        thread: id,
                        subagent: None,
                        error: io::Error::other(error.to_string()),
                    });
                }
            }
        }
        Ok((engine, failures))
    }

    /// Open the Thread `handoff` carries as it was: its log as that was read,
    /// then what it held beside it. Answers its Sessions, to thaw; refused,
    /// their processes are ended.
    fn take_over(&mut self, handoff: OpenedHandoff) -> Result<Taken, LoadError> {
        let OpenedHandoff { thread: id, resend, taken, read } = handoff;
        let read = read.and_then(|(Carried { generation, published, mut live, .. }, log)| {
            self.published.insert(id, published);
            let managed = std::mem::take(&mut live.managed_subagents);
            let managed = serde_json::from_value(managed).map_err(unread)?;
            let stopped = |_| Err(io::Error::other("its read stopped").into());
            Ok((generation, live, managed, log.join().unwrap_or_else(stopped)?))
        });
        let (generation, live, managed_subagents, log) = match read {
            Ok(read) => read,
            Err(error) => {
                taken.end(&mut *self.given);
                return Err(error);
            }
        };
        let OpenedLog { writer, pages, reader, recalled } = log;
        let mut activity = Journaled::new(reader, self.boot);
        activity.reset = false;
        // The windows go on from what they have, which nothing here says.
        activity.told_from = writer.end();
        let to = Handed { provider: writer.facts().provider, session: live.resume.clone() };
        let mut native_queue = live.native_queue.open(live.awaiting, to, recalled.held);
        if resend {
            native_queue.turn_ended(true);
        }
        let start = Start {
            generation,
            activity,
            writer,
            desk: Desk::new(pages),
            native_queue,
            announced: announced::Announced::open(&self.store, id),
        };
        let mut state = Thread::fresh(start, None, live.resume);
        state.prompt_history = PromptHistory::new(recalled.prompts);
        state.resume_at = recalled.resume_at;
        // What it held beside them.
        state.resume_lost = live.resume_lost;
        state.history_errors = live.history_errors;
        state.wake_waiting = live.wake_waiting;
        state.woken = live.woken;
        state.settled_at = live.settled_at;
        state.scheduled_work = live.scheduled_work;
        state.held = live.held;
        state.read_back_at = live.read_back_at;
        state.branch = live.branch;
        state.follow = live.follow;
        state.preface_pending = live.preface_pending;
        state.carry = live.carry;
        state.first_prompt_sent = live.first_prompt_sent;
        state.resume_said = live.resume_said;
        // A title being written there is asked again here: the answer
        // would come back to a process that is gone.
        state.titling = match live.titling {
            titles::Titling::Writing(prompt) => titles::Titling::Owed(prompt),
            titling => titling,
        };
        state.suggestion = live.suggestion;
        state.suggestion_revision = live.suggestion_revision;
        state.agent_args = live.agent_args;
        state.account = live.account;
        state.managed_subagents = managed_subagents;
        state.next_subagent = live.next_subagent;
        // What the Server holds of it, as its Activity told it there.
        if state.held {
            state.sync_server_holds();
        }
        // What the Server before was still finding out.
        if state.native_queue.unsettled() {
            state.ask_what_was_read();
        }
        if state.at_rest() {
            // Its log was read to open it. One that works is soon asked for
            // more, and goes on from there.
            state.desk.let_go_unused(Duration::ZERO);
        }
        self.threads.insert(id, state);
        self.note_open(id);
        if let Some(subject) = live.visible_subject {
            self.visible_subjects.insert(id, subject);
        }
        if live.stale {
            self.stale_sessions.insert(id);
        }
        Ok(taken)
    }

    /// Put `taken` into the open Thread `id`, each Session thawed around
    /// the process its hand-off holds: built as a start of it would be,
    /// none started; a managed Subagent's on another machine, by whoever
    /// gave it (`given`). One that will not thaw ends as a Session whose
    /// provider died; one with no Thread or managed Subagent to go to has
    /// its process ended.
    fn take_back(&mut self, id: ThreadId, taken: Taken) -> Vec<ThawFailure> {
        let project = self.project_id(id);
        let Some(thread) = self.threads.get_mut(&id) else {
            taken.end(&mut *self.given);
            return Vec::new();
        };
        let Taken { main, subagents } = taken;
        let mut failures = Vec::new();
        if let Some(handoff) = main {
            let cwd = checkout::effective_cwd(
                thread.session_project_root.as_deref(),
                thread.workspace.as_ref(),
            )
            .map(Path::to_path_buf);
            let additional_directories =
                project_additional_directories(&self.registry, project, cwd.as_deref());
            let request = thread.spawn_request(
                id,
                cwd.as_deref(),
                additional_directories,
                thread.agent_launch(thread.provider),
            );
            match self.spawner.thaw(request, handoff) {
                Ok(session) => thread.session = Some(SessionLifecycle::ready(session)),
                Err(error) => failures.push(ThawFailure {
                    thread: id,
                    subagent: None,
                    error,
                }),
            }
        }
        for (sub_id, handoff) in subagents {
            let account = thread
                .managed_subagents
                .get(&sub_id)
                .map(|managed| thread.account_for(managed.provider, managed.model.as_deref(), &self.active_accounts));
            let (Some(account), Some(managed)) =
                (account, thread.managed_subagents.get_mut(&sub_id))
            else {
                self.given.end(handoff);
                continue;
            };
            if managed.machine.is_some() {
                match self.given.thaw(handoff) {
                    Ok(session) => managed.session = Some(SessionLifecycle::ready(session)),
                    Err(error) => failures.push(ThawFailure {
                        thread: id,
                        subagent: Some(sub_id),
                        error,
                    }),
                }
                continue;
            }
            let request = SpawnRequest {
                thread: None,
                provider: managed.provider,
                account,
                model: managed.model.as_deref(),
                effort: managed.effort.as_deref(),
                resume: None,
                resume_at: None,
                permission_mode: None,
                name: Some(&managed.title),
                cwd: managed.cwd.as_deref(),
                additional_directories: project_additional_directories(
                    &self.registry,
                    project,
                    managed.cwd.as_deref(),
                ),
                launch: AgentLaunch::default(),
                owner: None,
                cap: managed.cap,
                delegated_from: None,
            };
            match self.spawner.thaw(request, handoff) {
                Ok(session) => managed.session = Some(SessionLifecycle::ready(session)),
                Err(error) => failures.push(ThawFailure {
                    thread: id,
                    subagent: Some(sub_id),
                    error,
                }),
            }
        }
        for failure in &failures {
            self.end_session_frozen(id, failure.subagent.as_deref(), &failure.error);
        }
        failures
    }

    /// End a Session of `id` that cannot go on after a freeze, as one whose
    /// provider died: its Thread hears it close, on the path every event
    /// takes, and so does its log.
    fn end_session_frozen(&mut self, id: ThreadId, subagent: Option<&str>, error: &io::Error) {
        let reason = format!("its agent could not be handed over: {error}");
        ferrite_core::log!("thread {id}: {reason}");
        let mut update = PaneUpdate::new(id);
        let Some(thread) = self.threads.get_mut(&id) else {
            return;
        };
        let closed = SessionEvent::Closed { reason };
        match subagent {
            Some(sub_id) => {
                let now = ferrite_core::clock::instant();
                subagents::handle_managed_event(thread, sub_id, closed, now, &mut update);
                thread.state_changed = true;
                self.published.entry(id).or_default().digest_owed = true;
            }
            None => {
                // A Session's last word: no alias to read history back for.
                let mut reloads = Vec::new();
                let mut hearing = events::Hearing {
                    limit_cache: &mut self.limit_cache,
                    allowance_thresholds: &self.allowance_thresholds,
                    allowance_warnings: &mut self.allowance_warnings,
                    model_cache: &mut self.model_cache,
                    models_changed: &mut self.models_changed,
                    most_children: self.store.activity_limits().max_children,
                    history_reloads: &mut reloads,
                };
                let mut heard = events::Heard::default();
                hearing.take(id, thread, closed, &mut update, &mut heard);
                thread.session_closed(&mut update);
                self.visible_subjects.remove(&id);
            }
        }
    }

    /// The Session `handoff` froze of one started by
    /// `spawn_ephemeral_session`, around the process it holds: built from
    /// `request` as that start built it. Refused, the process is ended.
    pub fn thaw_ephemeral_session(
        &mut self,
        request: SpawnRequest,
        handoff: SessionHandoff,
    ) -> io::Result<Box<dyn Session>> {
        self.spawner.thaw(request, handoff)
    }

    fn boot_identity(&self) -> BootIdentity {
        BootIdentity {
            boot_id: self.boot_id.clone(),
            boot: self.boot,
            revision: self.revision,
            next_generation: NEXT_GENERATION.load(Ordering::Relaxed),
        }
    }
}

/// The ids of `thread`'s managed Subagents that have a Session.
fn in_session(thread: &Thread) -> Vec<String> {
    thread
        .managed_subagents
        .iter()
        .filter(|(_, managed)| managed.session.is_some())
        .map(|(sub_id, _)| sub_id.clone())
        .collect()
}

impl<H> EngineHandoff<H> {
    /// The Threads it carries, in the order they opened.
    pub fn threads(&self) -> impl Iterator<Item = ThreadId> + '_ {
        self.threads.iter().map(|thread| thread.thread)
    }

    /// Carry `session`, frozen by whoever ran it, under `id`.
    pub fn carry_ephemeral(&mut self, id: String, session: SessionHandoff<H>) {
        self.ephemeral.push((id, session));
    }

    /// Take back every Session `carry_ephemeral` carries.
    pub fn take_ephemeral(&mut self) -> Vec<(String, SessionHandoff<H>)> {
        std::mem::take(&mut self.ephemeral)
    }

    /// The same Engine around other handles: `move_session` of each
    /// Session's hand-off.
    fn moved<T>(
        &self,
        mut move_session: impl FnMut(&SessionHandoff<H>) -> io::Result<SessionHandoff<T>>,
    ) -> io::Result<EngineHandoff<T>> {
        let threads = self
            .threads
            .iter()
            .map(|thread| {
                Ok(ThreadHandoff {
                    thread: thread.thread,
                    carried: thread.carried.clone(),
                    resend: thread.resend,
                    session: thread.session.as_ref().map(&mut move_session).transpose()?,
                    subagents: thread
                        .subagents
                        .iter()
                        .map(|(id, session)| Ok((id.clone(), move_session(session)?)))
                        .collect::<io::Result<_>>()?,
                })
            })
            .collect::<io::Result<_>>()?;
        let ephemeral = self
            .ephemeral
            .iter()
            .map(|(id, session)| Ok((id.clone(), move_session(session)?)))
            .collect::<io::Result<_>>()?;
        Ok(EngineHandoff {
            boot: self.boot.clone(),
            notifications: self.notifications.clone(),
            attention: self.attention.clone(),
            threads,
            ephemeral,
            active_accounts: self.active_accounts.clone(),
        })
    }

    fn sessions(&self) -> impl Iterator<Item = &SessionHandoff<H>> {
        let ephemeral = self.ephemeral.iter().map(|(_, session)| session);
        self.threads
            .iter()
            .flat_map(|thread| {
                thread
                    .session
                    .iter()
                    .chain(thread.subagents.iter().map(|(_, session)| session))
            })
            .chain(ephemeral)
    }
}

impl<H: Clone> EngineHandoff<H> {
    /// Every process its Sessions hand over, by its handles alone.
    pub fn processes(&self) -> Vec<ProcessHandoff<H>> {
        self.sessions().filter_map(SessionHandoff::process).collect()
    }
}

impl EngineHandoff {
    /// The hand-off as `successor` will hold it, every Session's handles
    /// duplicated into it (`SessionHandoff::transfer`). This one stays
    /// whole: a restart that fails after this still thaws from it.
    #[cfg(windows)]
    pub fn transfer(
        &self,
        successor: std::os::windows::io::BorrowedHandle<'_>,
    ) -> io::Result<EngineHandoff<Transferred>> {
        self.moved(|session| session.transfer(successor))
    }

    /// The hand-off as this process will hold it after `exec`
    /// (`SessionHandoff::transfer`).
    #[cfg(unix)]
    pub fn transfer(&self) -> EngineHandoff<Transferred> {
        self.moved(|session| Ok(session.transfer()))
            .expect("a transfer in place cannot fail")
    }

    /// Let every Session's pipes survive `exec`, or no longer
    /// (`SessionHandoff::keep_across_exec`).
    #[cfg(unix)]
    pub fn keep_across_exec(&self, keep: bool) -> io::Result<()> {
        self.sessions().try_for_each(|session| session.keep_across_exec(keep))
    }

    /// End every process it hands over: a hand-off no Server will take on.
    pub fn end(self) {
        for thread in self.threads {
            thread.session.into_iter().for_each(SessionHandoff::end);
            for (_, session) in thread.subagents {
                session.end();
            }
        }
        for (_, session) in self.ephemeral {
            session.end();
        }
    }
}

impl EngineHandoff<Transferred> {
    /// Whether this build can read all that keeps a Session running, down to
    /// what each part carries for its own reader alone: asked before a handle
    /// is owned, so a build that cannot leaves every process as it found it.
    pub fn check(&self) -> io::Result<()> {
        let invalid = |error| io::Error::new(io::ErrorKind::InvalidData, error);
        for thread in &self.threads {
            let Carried { live, .. } = Carried::deserialize(&thread.carried).map_err(invalid)?;
            BTreeMap::<String, subagents::ManagedSubagent>::deserialize(live.managed_subagents).map_err(invalid)?;
        }
        self.sessions().try_for_each(SessionHandoff::check)
    }

    /// Own every handle a predecessor transferred into this process
    /// (`SessionHandoff::adopt`), all or none: should one Session's fail,
    /// every process it hands over is ended, so none runs on with nothing
    /// here to own it.
    ///
    /// # Safety
    ///
    /// As `SessionHandoff::adopt`'s, for every Session it carries.
    pub unsafe fn adopt(self) -> io::Result<EngineHandoff> {
        let EngineHandoff {
            boot,
            notifications,
            attention,
            threads,
            ephemeral,
            active_accounts,
        } = self;
        let mut failed = None;
        // A Session that fails has ended its own process.
        let mut adopt = |session: SessionHandoff<Transferred>| {
            // SAFETY: the caller's, for each Session.
            match unsafe { session.adopt() } {
                Ok(session) => Some(session),
                Err(error) => {
                    failed.get_or_insert(error);
                    None
                }
            }
        };
        let threads = threads
            .into_iter()
            .map(|thread| ThreadHandoff {
                thread: thread.thread,
                carried: thread.carried,
                resend: thread.resend,
                session: thread.session.and_then(&mut adopt),
                subagents: thread
                    .subagents
                    .into_iter()
                    .filter_map(|(id, session)| Some((id, adopt(session)?)))
                    .collect(),
            })
            .collect();
        let ephemeral = ephemeral
            .into_iter()
            .filter_map(|(id, session)| Some((id, adopt(session)?)))
            .collect();
        let handoff = EngineHandoff {
            boot,
            notifications,
            attention,
            threads,
            ephemeral,
            active_accounts,
        };
        match failed {
            None => Ok(handoff),
            Some(error) => {
                handoff.end();
                Err(error)
            }
        }
    }
}

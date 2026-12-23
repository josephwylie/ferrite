//! One open Thread as a window holds it (ADR 0025): an Activity built from
//! exactly the inputs the Engine applied, as its messages carry them, and
//! the Thread's state from its latest `thread` message. What `ThreadView`
//! reads, the window draws.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ferrite_core::activity::{
    Activity, ActivityInput, ActivityLimits, ActivityView, DecisionHandle, PendingDecision,
    Subject, ToolTiming,
};
use ferrite_core::checkout::WorkspaceBinding;
use ferrite_core::digest::{Digest, Turn};
use ferrite_core::pane_update::{event_changes_content, PaneUpdate};
use ferrite_core::prompt_queue::{Delivery, FollowUp, QueueItem};
use ferrite_core::protocol::{self, ServerMessage, ThreadState, WireInput};
use ferrite_core::provider::Provider;
use ferrite_core::transcript::{Input, Transcript};
use ferrite_core::{ControlKind, Decision, ModelInfo, PermissionModeChoice, SessionCommand, ThreadId};

pub(crate) struct Mirror {
    activity: Activity,
    /// What its Activity retains: the Engine's.
    limits: ActivityLimits,
    /// The Session generation the last `Connect` named: what attributed
    /// inputs are applied under, as the Engine applied them.
    generation: u64,
    /// The last input applied.
    pub(crate) seq: u64,
    facts: Option<Facts>,
    /// What every window reads of the Thread away from its Transcript.
    digest: Option<HeldDigest>,
    /// Whether this window streams the Thread's Activity (ADR 0032).
    watched: bool,
    /// Whether the Activity holds the stream: what a view reads first, the
    /// digest standing in until it does.
    loaded: bool,
    /// A history on its way, held until the whole has arrived: the Pane
    /// draws it at once, never its oldest pieces first.
    arriving: Option<Vec<WireInput>>,
    /// Server identities survive a history rebuild; local replay counters do not.
    decision_handles: HashMap<String, DecisionHandle>,
}

/// A `ThreadState` in core types, so a view can lend borrows of it.
struct Facts {
    generation: u64,
    provider: Provider,
    /// `None` for an account of a kind this window does not know.
    account: Option<ferrite_core::account::Account>,
    /// The account it is pinned to; `None` follows the active one, as
    /// does a pin of a kind this window does not know.
    pin: Option<ferrite_core::account::Account>,
    project: Option<ferrite_core::project::ProjectId>,
    model: Option<String>,
    effort: Option<String>,
    title: Option<String>,
    snooze: Option<ferrite_core::snooze::Snooze>,
    owner: Option<ferrite_core::ThreadOwner>,
    workspace: Option<WorkspaceBinding>,
    session_project_root: Option<PathBuf>,
    first_prompt_sent: bool,
    has_prompt_history: bool,
    starting: bool,
    waiting: Option<protocol::WireWait>,
    tuning: bool,
    native_queue_pending: bool,
    steers: bool,
    queue: Vec<QueueItem>,
    suggestion: Option<String>,
    commands: Vec<SessionCommand>,
    models: Vec<ModelInfo>,
    permission_mode: Option<String>,
    sandbox: Option<String>,
    permission_modes: Vec<PermissionModeChoice>,
    controls: Vec<ControlKind>,
    store_error: Option<String>,
    for_draft: bool,
    resume_lost: bool,
    recovered: usize,
    wants_listing: bool,
    history_errors: HashMap<String, String>,
    titling: bool,
}

/// The queue a Server sent; one older than `ThreadState::queue` sends only
/// its texts, whose delivery and ids it never said.
fn queue_of(queue: Vec<QueueItem>, queued: &[String]) -> Vec<QueueItem> {
    if !queue.is_empty() {
        return queue;
    }
    queued
        .iter()
        .map(|text| QueueItem {
            id: String::new(),
            text: text.clone(),
            delivery: Delivery::Unknown,
        })
        .collect()
}

impl From<ThreadState> for Facts {
    fn from(state: ThreadState) -> Self {
        Self {
            generation: state.generation,
            provider: state.provider,
            account: (&state.account).try_into().ok(),
            pin: state.pin.as_ref().and_then(|pin| pin.try_into().ok()),
            project: state.project,
            model: state.model,
            effort: state.effort,
            title: state.title,
            snooze: state.snooze,
            owner: state.owner,
            workspace: state
                .workspace
                .as_ref()
                .and_then(|binding| binding.try_into().ok()),
            session_project_root: state.session_project_root,
            first_prompt_sent: state.first_prompt_sent,
            has_prompt_history: state.has_prompt_history,
            starting: state.starting,
            waiting: state.waiting,
            tuning: state.tuning,
            native_queue_pending: state.native_queue_pending,
            steers: state.steers.unwrap_or(state.provider != ferrite_core::provider::Provider::Grok),
            queue: queue_of(state.queue, &state.queued),
            suggestion: state.suggestion,
            commands: state.commands.iter().map(Into::into).collect(),
            models: state.models,
            permission_mode: state.permission_mode,
            sandbox: state.sandbox,
            permission_modes: state
                .permission_modes
                .into_iter()
                .map(|mode| PermissionModeChoice {
                    value: mode.value,
                    label: mode.label,
                })
                .collect(),
            controls: state
                .controls
                .iter()
                .filter_map(|kind| kind.try_into().ok())
                .collect(),
            store_error: state.store_error,
            for_draft: state.for_draft,
            resume_lost: state.resume_lost,
            recovered: state.recovered.len(),
            wants_listing: state.wants_listing,
            titling: state.titling,
            history_errors: state
                .history_errors
                .into_iter()
                .map(|error| (error.agent, error.error))
                .collect(),
        }
    }
}

/// A digest as a window holds it: with what a view lends of it in core
/// types.
struct HeldDigest {
    digest: Digest,
    pending: Vec<PendingDecision>,
    turn: Turn,
}

impl HeldDigest {
    /// `boot` is the Engine's clock zero on this side.
    fn of(digest: Digest, boot: Instant) -> Self {
        let pending = digest
            .pending
            .iter()
            .filter_map(|entry| {
                Some(PendingDecision {
                    handle: (&entry.handle).into(),
                    subject: match &entry.subject {
                        Some(subject) => Some(subject.try_into().ok()?),
                        None => None,
                    },
                    decision: (&entry.decision).try_into().ok()?,
                    submitting: false,
                    reply_error: None,
                })
            })
            .collect();
        let turn = Turn {
            status: digest.status.into(),
            outcome: digest
                .outcome
                .as_ref()
                .and_then(|outcome| outcome.try_into().ok()),
            started: digest
                .turn_started_ms
                .map(|at| protocol::instant_at(at, boot)),
        };
        Self {
            digest,
            pending,
            turn,
        }
    }
}

impl Mirror {
    fn new(limits: ActivityLimits) -> Self {
        Self {
            activity: Activity::new(limits),
            limits,
            generation: 0,
            seq: 0,
            facts: None,
            digest: None,
            watched: true,
            loaded: false,
            arriving: None,
            decision_handles: HashMap::new(),
        }
    }

    /// An empty Activity: what a history rebuilds from, and what a window
    /// holds of a Thread it lets go. It keeps what the digest said the
    /// Server holds of it, which no history carries.
    fn start_over(&mut self) {
        self.activity = Activity::new(self.limits);
        self.generation = 0;
        self.server_holds_from_digest();
    }

    /// What the Server holds of the Thread, its PR watches (ADR 0046) and
    /// its Delegates (ADR 0047), comes with its digest, never with its
    /// inputs.
    fn server_holds_from_digest(&mut self) {
        if let Some(held) = &self.digest {
            self.activity.set_watching(held.digest.watching.clone());
            self.activity.set_delegating(held.digest.delegating.clone());
        }
    }

    fn apply(&mut self, input: ActivityInput, update: &mut PaneUpdate) {
        let content_changed = match &input {
            ActivityInput::Main {
                input: Input::Event(event),
                ..
            } => event_changes_content(event),
            ActivityInput::Observe { event, .. } => {
                event_changes_content(&ferrite_core::SessionEvent::Activity(event.clone()))
            }
            ActivityInput::Main { .. }
            | ActivityInput::Replay(_)
            | ActivityInput::ReplayEvent(_)
            | ActivityInput::Running { .. } => true,
            _ => false,
        };
        if let ActivityInput::Connect { generation, .. } = input {
            self.generation = generation;
        }
        update.absorb(self.activity.apply(input), content_changed);
        self.restore_decision_handles(update);
    }

    fn restore_decision_handles(&mut self, update: &mut PaneUpdate) {
        for handle in self.decision_handles.values() {
            update.activity_changed |= self.activity.restore_decision_handle(handle);
        }
    }

    fn apply_wire(&mut self, input: &WireInput, at: Instant, update: &mut PaneUpdate) {
        if let Some(input) = protocol::incoming(input, self.generation, at) {
            self.apply(input, update);
        }
    }
}

/// The open Threads' mirrors, fed from the Engine's messages.
#[derive(Default)]
pub struct Mirrors {
    /// The boot of the Server every mirror's `seq` counts in; `None` for an
    /// Engine in this process. A resume names it, so a Server is never
    /// asked to resume from another boot's `seq`.
    boot: Option<String>,
    threads: std::collections::BTreeMap<ThreadId, Mirror>,
    /// What changed for each Pane since the window last asked.
    updates: Vec<PaneUpdate>,
    /// Threads whose Activity started over: every Block is new to the Pane.
    restarted: Vec<ThreadId>,
    /// A Session announced other models, or a Thread's model or effort
    /// moved, since the window last asked: an open model picker's ✓.
    models_changed: bool,
    /// Whether the Engine sends digests: only then can a window hold less
    /// than every open Thread whole.
    digested: bool,
    /// What each mirror's Activity retains: what the Engine's does, or the
    /// mirrors drift from it.
    limits: ActivityLimits,
}

impl Mirrors {
    /// No mirrors yet, each to retain what `limits` allow.
    pub(crate) fn retaining(limits: ActivityLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// Attached to a Server on `boot_id`: on the boot the mirrors count in,
    /// a restart that handed the boot on included, they carry on; on any
    /// other they start over.
    pub(crate) fn attached_to(&mut self, boot_id: &str) {
        if self.boot.as_deref() != Some(boot_id) {
            *self = Self {
                boot: Some(boot_id.to_owned()),
                ..Self::retaining(self.limits)
            };
        }
    }

    /// Apply one message. `boot` is the Engine's clock zero on this side.
    pub fn receive(&mut self, message: ServerMessage, boot: Instant) {
        let limits = self.limits;
        match message {
            ServerMessage::History { thread, .. }
            | ServerMessage::HistoryEnd { thread, .. }
            | ServerMessage::Input { thread, .. }
            | ServerMessage::ToolDraft { thread, .. }
                if self
                    .threads
                    .get(&thread)
                    .is_some_and(|mirror| !mirror.watched) => {}
            ServerMessage::History {
                thread,
                after,
                inputs,
            } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                if after == 0 {
                    mirror.arriving = Some(Vec::new());
                }
                // A piece that does not follow the one held is the rest of
                // a history this window let go: it goes, and its end with it.
                match &mut mirror.arriving {
                    Some(arriving) if arriving.len() as u64 == after => arriving.extend(inputs),
                    _ => mirror.arriving = None,
                }
            }
            ServerMessage::HistoryEnd { thread, seq, live } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                if let Some(history) = mirror.arriving.take() {
                    mirror.start_over();
                    self.restarted.push(thread);
                    mirror.seq = seq;
                    mirror.loaded = true;
                    let update = updated(&mut self.updates, thread);
                    for input in &history {
                        mirror.apply_wire(input, boot, update);
                    }
                    for input in &live {
                        mirror.apply_wire(input, ferrite_core::clock::instant(), update);
                    }
                }
            }
            ServerMessage::Input {
                thread,
                seq,
                at_ms,
                input,
            } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                mirror.seq = seq;
                mirror.loaded = true;
                let update = updated(&mut self.updates, thread);
                mirror.apply_wire(&input, protocol::instant_at(at_ms, boot), update);
            }
            ServerMessage::ToolDraft {
                thread,
                id,
                name,
                input,
            } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                let update = updated(&mut self.updates, thread);
                mirror.apply(
                    ActivityInput::Main {
                        input: Input::Event(ferrite_core::SessionEvent::ToolDraft { id, name, input }),
                        at: ferrite_core::clock::instant(),
                    },
                    update,
                );
            }
            ServerMessage::Thread { state, .. } => {
                let thread = state.thread;
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                let facts = Facts::from(state);
                self.models_changed |= mirror.facts.as_ref().is_none_or(|before| {
                    (&before.models, &before.model, &before.effort)
                        != (&facts.models, &facts.model, &facts.effort)
                });
                mirror.facts = Some(facts);
                updated(&mut self.updates, thread).activity_changed = true;
            }
            ServerMessage::Digest { thread, digest } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                mirror.digest = Some(HeldDigest::of(digest, boot));
                mirror.server_holds_from_digest();
                self.digested = true;
                updated(&mut self.updates, thread).activity_changed = true;
            }
            ServerMessage::Decision { thread, handle, .. } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                let handle: DecisionHandle = (&handle).into();
                mirror
                    .decision_handles
                    .insert(handle.request_id.clone(), handle);
                mirror.restore_decision_handles(updated(&mut self.updates, thread));
            }
            ServerMessage::DecisionClosed { thread, handle, .. } => {
                if let Some(mirror) = self.threads.get_mut(&thread) {
                    let handle: DecisionHandle = (&handle).into();
                    if mirror.decision_handles.get(&handle.request_id) == Some(&handle) {
                        mirror.decision_handles.remove(&handle.request_id);
                    }
                }
            }
            ServerMessage::Roster { roster, .. } => {
                self.threads
                    .retain(|thread, _| roster.open.contains(thread));
            }
            _ => {}
        }
    }

    /// A reconnect's snapshot precedes history and may already name a
    /// pending request. Keep those identities when the history resets Activity.
    pub(crate) fn restore_decisions(&mut self, pending: &[protocol::PendingEntry]) {
        for mirror in self.threads.values_mut() {
            mirror.decision_handles.clear();
        }
        for entry in pending {
            self.receive(
                ServerMessage::Decision {
                    thread: entry.thread,
                    subject: entry.subject.clone(),
                    handle: entry.handle.clone(),
                    decision: entry.decision.clone(),
                },
                ferrite_core::clock::instant(),
            );
        }
    }

    /// Each mirror's highlighter answers, as the Engine drains its own.
    pub(crate) fn drain_highlights(&mut self) {
        for (&thread, mirror) in &mut self.threads {
            let update = updated(&mut self.updates, thread);
            mirror.apply(ActivityInput::DrainHighlights, update);
        }
    }

    pub(crate) fn take_models_changed(&mut self) -> bool {
        std::mem::take(&mut self.models_changed)
    }

    /// What changed for each Pane since the last call.
    pub(crate) fn take_updates(&mut self) -> Vec<PaneUpdate> {
        for thread in std::mem::take(&mut self.restarted) {
            if let Some(mirror) = self.threads.get(&thread) {
                let update = updated(&mut self.updates, thread);
                update.dirty = mirror
                    .activity
                    .view()
                    .main()
                    .transcript()
                    .blocks()
                    .iter()
                    .map(|block| block.id)
                    .collect();
                update.activity_changed = true;
            }
        }
        std::mem::take(&mut self.updates)
            .into_iter()
            .filter(|update| {
                update.activity_changed || !update.dirty.is_empty() || !update.subjects.is_empty()
            })
            .collect()
    }

    /// The last input this window applied to a Thread: where a resume
    /// picks up. None for a Thread it does not hold: its history comes
    /// whole.
    pub fn seq(&self, thread: ThreadId) -> Option<u64> {
        self.threads
            .get(&thread)
            .filter(|mirror| mirror.watched && mirror.loaded)
            .map(|mirror| mirror.seq)
    }

    /// Where a Server's stream of `thread` picks up: after its `seq`, on
    /// the boot that counts it.
    pub(crate) fn resume(&self, thread: ThreadId) -> Option<protocol::Resume> {
        Some(protocol::Resume {
            boot_id: self.boot.clone()?,
            after: self.seq(thread)?,
        })
    }

    /// A Server's snapshot: whether it sends digests, and each open
    /// Thread's.
    pub(crate) fn attached(&mut self, digests: Option<Vec<protocol::ThreadDigest>>, boot: Instant) {
        self.digested = digests.is_some();
        for protocol::ThreadDigest { thread, digest } in digests.unwrap_or_default() {
            self.receive(ServerMessage::Digest { thread, digest }, boot);
        }
    }

    /// The Threads whose digest says the Server holds them at work.
    pub(crate) fn at_work(&self) -> impl Iterator<Item = ThreadId> + '_ {
        self.threads
            .iter()
            .filter(|(_, mirror)| {
                mirror
                    .digest
                    .as_ref()
                    .is_some_and(|held| held.digest.at_work)
            })
            .map(|(&thread, _)| thread)
    }

    /// Whether this window streams `thread` (`Mirrors::watch_only`): what
    /// an Engine in this process streams a fresh watch from.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn watched(&self, thread: ThreadId) -> bool {
        self.threads
            .get(&thread)
            .is_some_and(|mirror| mirror.watched)
    }

    /// Whether the Engine sends digests.
    pub(crate) fn digested(&self) -> bool {
        self.digested
    }

    /// Stream only these Threads: the rest let go of their Activity and
    /// read from their digests.
    pub(crate) fn watch_only(&mut self, watched: &[ThreadId]) {
        for (&thread, mirror) in &mut self.threads {
            let wanted = watched.contains(&thread);
            if mirror.watched && !wanted {
                mirror.start_over();
                mirror.seq = 0;
                mirror.loaded = false;
                mirror.arriving = None;
                updated(&mut self.updates, thread).activity_changed = true;
            }
            mirror.watched = wanted;
        }
    }

    /// Only these Threads are open: the rest go.
    pub(crate) fn retain(&mut self, open: &[ThreadId]) {
        self.threads.retain(|thread, _| open.contains(thread));
    }

    pub(crate) fn threads(&self) -> Vec<ThreadId> {
        self.threads.keys().copied().collect()
    }

    /// Whether a Draft's first send is starting this Thread.
    pub(crate) fn for_draft(&self, thread: ThreadId) -> bool {
        self.facts(thread).is_some_and(|facts| facts.for_draft)
    }

    /// Whether some Thread's binding waits on a fresh worktree listing.
    pub(crate) fn wants_listing(&self) -> bool {
        self.threads
            .values()
            .filter_map(|mirror| mirror.facts.as_ref())
            .any(|facts| facts.wants_listing)
    }

    /// Why a Subagent's history could not be read back, if it could not.
    pub(crate) fn history_error(&self, thread: ThreadId, subject: &Subject) -> Option<&str> {
        let mirror = self.threads.get(&thread)?;
        let Subject::Subagent(key) = mirror.activity.view().canonical_subject(subject) else {
            return None;
        };
        mirror
            .facts
            .as_ref()?
            .history_errors
            .get(key.as_str())
            .map(String::as_str)
    }

    fn facts(&self, thread: ThreadId) -> Option<&Facts> {
        self.threads.get(&thread)?.facts.as_ref()
    }

    pub fn view(&self, thread: ThreadId) -> Option<ThreadView<'_>> {
        let mirror = self.threads.get(&thread)?;
        Some(ThreadView {
            thread,
            activity: mirror.activity.view(),
            facts: mirror.facts.as_ref()?,
            stand_in: mirror.digest.as_ref().filter(|_| !mirror.loaded),
            digest: mirror.digest.as_ref().map(|held| &held.digest),
            loaded: mirror.loaded,
        })
    }
}

fn updated(updates: &mut Vec<PaneUpdate>, thread: ThreadId) -> &mut PaneUpdate {
    let index = match updates.iter().position(|update| update.thread == thread) {
        Some(index) => index,
        None => {
            updates.push(PaneUpdate::new(thread));
            updates.len() - 1
        }
    };
    &mut updates[index]
}

/// An open Thread's facts, read through `Cockpit::thread`. Every accessor
/// hands back a borrow of the Cockpit itself (`'a`), so a caller keeps the
/// facts it read after the handle is gone.
#[derive(Clone, Copy)]
pub struct ThreadView<'a> {
    thread: ThreadId,
    activity: ActivityView<'a>,
    facts: &'a Facts,
    /// The digest's answers, while this window does not hold the Activity.
    stand_in: Option<&'a HeldDigest>,
    digest: Option<&'a Digest>,
    loaded: bool,
}

impl<'a> ThreadView<'a> {
    /// Changes whenever this Thread receives a replacement Session.
    pub fn generation(&self) -> u64 {
        self.facts.generation
    }

    pub fn supports_control(&self, kind: ControlKind) -> bool {
        self.facts.controls.contains(&kind)
    }

    pub fn permission_modes(&self) -> Vec<PermissionModeChoice> {
        self.facts.permission_modes.clone()
    }

    pub fn activity(&self) -> ActivityView<'a> {
        self.activity
    }

    pub fn store_error(&self) -> Option<&'a str> {
        self.facts.store_error.as_deref()
    }

    pub fn transcript(&self) -> &'a Transcript {
        self.activity.main().transcript()
    }

    /// Whether the transcript holds this Thread's history: a window streams
    /// it only once it draws the Thread, so until then it is empty.
    pub fn history_loaded(&self) -> bool {
        self.loaded
    }

    /// Which backend serves this Thread.
    pub fn provider(&self) -> Provider {
        self.facts.provider
    }

    /// The account its Session runs on (ADR 0055); `None` for one of a
    /// kind this window does not know.
    pub fn account(&self) -> Option<&'a ferrite_core::account::Account> {
        self.facts.account.as_ref()
    }

    /// The account it is pinned to; `None` while it follows its
    /// provider's active account on its machine (ADR 0055).
    pub fn pin(&self) -> Option<&'a ferrite_core::account::Account> {
        self.facts.pin.as_ref()
    }

    pub fn project_id(&self) -> Option<ferrite_core::project::ProjectId> {
        self.facts.project
    }

    /// The model this Thread chose, in the window or by its launch
    /// arguments (#25) — the ✓ in the provider picker. `None` is the
    /// provider's default.
    pub fn model(&self) -> Option<&'a str> {
        self.facts.model.as_deref()
    }

    /// The model it runs, as its Composer's footer names it: its own
    /// choice, else what its Session announced. The Server's digest
    /// carries the same for a window that does not mirror it
    /// (`Engine::publish_digests`).
    pub fn running_model(&self) -> Option<&'a str> {
        self.model().or(self.transcript().model())
    }

    /// The reasoning effort this Thread chose, in the provider's own word.
    /// `None` is the operator's default for the provider.
    pub fn effort(&self) -> Option<&'a str> {
        self.facts.effort.as_deref()
    }

    /// The durable operator title, as this open Thread holds it.
    pub fn title(&self) -> Option<&'a str> {
        self.facts.title.as_deref()
    }

    /// Whose the Thread is when not the operator's (ADR 0037).
    pub fn owner(&self) -> Option<&'a ferrite_core::ThreadOwner> {
        self.facts.owner.as_ref()
    }

    /// The follow-up predicted for this Thread's last response, if one has
    /// landed and survived the filter. What the Composer's idle line offers
    /// and what Tab accepts.
    pub fn suggestion(&self) -> Option<&'a str> {
        self.facts.suggestion.as_deref()
    }

    /// What every window reads of this Thread away from its Transcript —
    /// its Wall card, counts and finish — as the Server last sent it, else
    /// folded here from the Activity: a Server too old to send digests
    /// mirrors every open Thread whole.
    pub fn snooze(&self) -> Option<ferrite_core::snooze::Snooze> {
        self.facts.snooze
    }

    pub fn digest(&self) -> Cow<'a, Digest> {
        match self.digest {
            Some(digest) => Cow::Borrowed(digest),
            None => Cow::Owned(Digest::of(
                self.thread,
                self.activity,
                None,
                ferrite_core::clock::instant(),
            )),
        }
    }

    /// The digest the Server sent, without the fallback.
    #[cfg(any(test, feature = "test-support"))]
    pub fn sent_digest(&self) -> Option<&'a Digest> {
        self.digest
    }

    /// Every Decision this Thread waits on, in the order they are answered.
    pub fn pending_decisions(&self) -> &'a [PendingDecision] {
        match self.stand_in {
            Some(held) => &held.pending,
            None => self.activity.decisions(),
        }
    }

    /// What this Thread is blocked on, if anything.
    pub fn pending(&self) -> Option<&'a Decision> {
        self.pending_decisions()
            .first()
            .map(|pending| &pending.decision)
    }

    /// Main's turn: what it does, how its last ended, since when it works.
    pub fn turn(&self) -> Turn {
        match self.stand_in {
            Some(held) => held.turn.clone(),
            None => Turn::of(self.transcript()),
        }
    }

    /// What this Thread is called without a title: its first prompt,
    /// shortened.
    pub fn prompt_title(&self) -> Option<String> {
        match self.stand_in {
            Some(held) => held.digest.prompt_title.clone(),
            None => ferrite_core::digest::prompt_title(self.transcript()),
        }
    }

    /// How many Subagents the Thread has.
    pub fn subagents(&self) -> usize {
        match self.stand_in {
            Some(held) => held.digest.subagents,
            None => self.activity.children().len(),
        }
    }

    /// The turn of the Subject a Pane shows: its own while this window holds
    /// the Activity, else Main's from the digest. `None` for a Subject the
    /// Thread does not hold.
    pub fn subject_turn(&self, subject: &Subject) -> Option<Turn> {
        match self.stand_in {
            Some(held) => Some(held.turn.clone()),
            None => self
                .activity
                .subject(subject)
                .map(|subject| Turn::of(subject.transcript())),
        }
    }

    /// How many Subagents work.
    pub fn working_descendants(&self) -> usize {
        match self.stand_in {
            Some(held) => held.digest.working_descendants,
            None => self.activity.working_descendants(),
        }
    }

    /// Every prompt not yet picked up, newest first: where each stands on
    /// its way into a turn, and the id `remove_queued_item` and
    /// `edit_queued_item` take.
    pub fn queue(&self) -> &'a [QueueItem] {
        &self.facts.queue
    }

    /// Whether a message sent while its turn runs can join that turn.
    pub fn steers(&self) -> bool {
        self.facts.steers
    }

    /// What a message sent while its turn runs does, `wanted` one of the
    /// two: queue, where the turn takes none.
    pub fn follow_up(&self, wanted: FollowUp) -> FollowUp {
        match self.steers() {
            true => wanted,
            false => FollowUp::Queue,
        }
    }

    /// The messages on their way to the agent, which the chat shows as not
    /// read yet, oldest first (`Delivery::in_chat`).
    pub fn unread(&self) -> impl Iterator<Item = &'a QueueItem> {
        let steers = self.steers();
        self.queue().iter().rev().filter(move |item| item.delivery.in_chat(steers))
    }

    /// The messages that wait behind the running turn, newest first: the
    /// queue strip's.
    pub fn waiting_turns(&self) -> impl Iterator<Item = &'a QueueItem> {
        let steers = self.steers();
        self.queue().iter().filter(move |item| !item.delivery.in_chat(steers))
    }

    /// Startup/replacement is pending; its choices and first prompt have
    /// not committed yet. Ready adapters never enter this state.
    pub fn starting(&self) -> bool {
        self.facts.starting
    }

    /// What its starting Session waits on (ADR 0057): a place on its
    /// server, or the server starting. `None` once it is not starting.
    pub fn waiting(&self) -> Option<protocol::WireWait> {
        self.facts.waiting.filter(|_| self.facts.starting)
    }

    /// Is a turn running? A prompt written now has to wait for it.
    pub fn busy(&self) -> bool {
        self.working() || self.starting()
    }

    /// Is the agent mid-turn? Unlike `busy`, a Session still starting
    /// (a launch's revival, a model or provider change) is not working.
    pub fn working(&self) -> bool {
        match self.stand_in {
            Some(held) => held.digest.working,
            None => self.activity.main().busy(),
        }
    }

    /// Whether work goes on behind Main: its Subagents, its transcript's
    /// background tasks, or a PR watch that holds the Thread.
    pub fn background_work(&self) -> bool {
        match self.stand_in {
            Some(held) => held.digest.background_work,
            None => self.activity.background_work(),
        }
    }

    /// ADR 0015's working: Main works, or only the work behind it does,
    /// and no Decision holds it.
    pub fn at_work(&self) -> bool {
        (self.working() || self.background_work()) && self.pending().is_none()
    }

    /// Whether a model or effort change waits on the provider's answer:
    /// the pickers hold until it lands.
    pub fn tuning(&self) -> bool {
        self.facts.tuning
    }

    pub fn needs_queue(&self) -> bool {
        self.busy() || self.operator_turn() || self.facts.native_queue_pending
    }

    /// Is an operator prompt out and unanswered? A Thread this window does
    /// not stream says so in its digest.
    pub fn operator_turn(&self) -> bool {
        match self.stand_in {
            Some(held) => held.digest.operator_turn,
            None => self.activity.main_operator_turn(),
        }
    }

    /// The checkout this Thread works in — what the Pane's chrome shows.
    pub fn workspace(&self) -> Option<&'a WorkspaceBinding> {
        self.facts.workspace.as_ref()
    }

    /// Where inside the binding its work happens (#24). `None` means the
    /// binding itself — today's behavior, and every Thread's starting point.
    pub fn session_project_root(&self) -> Option<&'a Path> {
        self.facts.session_project_root.as_deref()
    }

    /// Whether the first operator prompt has gone out — the one lock every
    /// pre-prompt control reads (#25, #29).
    pub fn first_prompt_sent(&self) -> bool {
        self.facts.first_prompt_sent
    }

    pub fn has_prompt_history(&self) -> bool {
        self.facts.has_prompt_history
    }

    /// The wall clocks of this Thread's tool calls, keyed by call id. Never
    /// a guess: a call with no measured clock is absent.
    pub fn tool_timings(&self) -> &'a HashMap<String, ToolTiming> {
        self.activity.main().tool_timings()
    }

    /// The live Session's command menu (#23): what `/` offers in this
    /// Thread's Composer. Empty until the Session announces one.
    pub fn commands(&self) -> &'a [SessionCommand] {
        &self.facts.commands
    }

    /// The models the live Session's install offers (#25). Empty until the
    /// Session announces a list.
    pub fn models(&self) -> &'a [ModelInfo] {
        &self.facts.models
    }

    /// Its provider cannot resume the conversation it saved: a fresh one
    /// is on offer (`Cockpit::start_fresh_conversation`).
    pub fn resume_lost(&self) -> bool {
        self.facts.resume_lost
    }

    /// Its Server's titler is writing its title from its first prompt.
    pub fn titling(&self) -> bool {
        self.facts.titling
    }

    /// How many prompts the provider handed back wait for the Composer.
    pub fn recovered(&self) -> Option<usize> {
        (self.facts.recovered > 0).then_some(self.facts.recovered)
    }

    /// The live Session's permission mode (#23): the meta row's mode chip.
    pub fn permission_mode(&self) -> Option<&'a str> {
        self.facts.permission_mode.as_deref()
    }

    /// The sandbox its provider announced for the live Session: the
    /// approval card's context word.
    pub fn sandbox(&self) -> Option<&'a str> {
        self.facts.sandbox.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::Mirrors;
    use ferrite_core::activity::ActivityInput;
    use ferrite_core::protocol::{self, Outgoing, ServerMessage, WireInput};
    use ferrite_core::transcript::Input;
    use ferrite_core::{SessionEvent, ThreadId};

    fn said(text: &str) -> WireInput {
        let input = ActivityInput::Main {
            input: Input::Event(SessionEvent::TextDelta {
                text: format!("{text}\n\n"),
            }),
            at: Instant::now(),
        };
        match protocol::outgoing(&input, None) {
            Outgoing::Input(input) => input,
            _ => unreachable!("a text delta crosses as an input"),
        }
    }

    fn shows(mirrors: &Mirrors, thread: ThreadId, text: &str) -> bool {
        mirrors.threads[&thread]
            .activity
            .view()
            .main()
            .transcript()
            .blocks()
            .iter()
            .any(|block| format!("{:?}", block.body).contains(text))
    }

    /// A window that lets a Thread go while its history crosses, and
    /// watches it again, draws none of the history it let go: its last
    /// pieces and end arrive ahead of the new history, and are dropped.
    #[test]
    fn a_history_let_go_while_crossing_draws_nothing() {
        let thread = ThreadId::new(1);
        let boot = Instant::now();
        let mut mirrors = Mirrors::default();
        mirrors.receive(
            ServerMessage::History {
                thread,
                after: 0,
                inputs: vec![said("oldest")],
            },
            boot,
        );
        mirrors.watch_only(&[]);
        mirrors.watch_only(&[thread]);
        mirrors.receive(
            ServerMessage::History {
                thread,
                after: 1,
                inputs: vec![said("tail of the old")],
            },
            boot,
        );
        mirrors.receive(
            ServerMessage::HistoryEnd {
                thread,
                seq: 2,
                live: Vec::new(),
            },
            boot,
        );
        assert!(!shows(&mirrors, thread, "tail of the old"));

        for (after, text) in [(0, "oldest"), (1, "latest")] {
            mirrors.receive(
                ServerMessage::History {
                    thread,
                    after,
                    inputs: vec![said(text)],
                },
                boot,
            );
        }
        mirrors.receive(
            ServerMessage::HistoryEnd {
                thread,
                seq: 2,
                live: Vec::new(),
            },
            boot,
        );
        assert!(shows(&mirrors, thread, "oldest") && shows(&mirrors, thread, "latest"));
    }
}

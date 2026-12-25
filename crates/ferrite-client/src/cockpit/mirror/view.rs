//! What a window reads of one open Thread: its facts, its digest, and the
//! `ThreadView` that answers from them and its Activity.

use std::borrow::Cow;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use ferrite_core::activity::{ActivityView, Drawn, PendingDecision, ToolTiming};
use ferrite_core::checkout::WorkspaceBinding;
use ferrite_core::digest::Turn;
use ferrite_core::prompt_queue::{Delivery, FollowUp, QueueItem};
use ferrite_core::provider::Provider;
use ferrite_core::transcript::{Block, BlockId, Row, Transcript};
use ferrite_core::{ControlKind, Decision, ModelInfo, PermissionModeChoice, SessionCommand};

use super::*;

/// A `ThreadState` in core types, so a view can lend borrows of it.
pub(super) struct Facts {
    pub(super) generation: u64,
    pub(super) provider: Provider,
    /// `None` for an account of a kind this window does not know.
    pub(super) account: Option<ferrite_core::account::Account>,
    /// The account it is pinned to; `None` follows the active one, as
    /// does a pin of a kind this window does not know.
    pub(super) pin: Option<ferrite_core::account::Account>,
    pub(super) project: Option<ferrite_core::project::ProjectId>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) title: Option<String>,
    pub(super) snooze: Option<ferrite_core::snooze::Snooze>,
    pub(super) owner: Option<ferrite_core::ThreadOwner>,
    pub(super) workspace: Option<WorkspaceBinding>,
    pub(super) session_project_root: Option<PathBuf>,
    pub(super) first_prompt_sent: bool,
    pub(super) has_prompt_history: bool,
    pub(super) starting: bool,
    pub(super) waiting: Option<protocol::WireWait>,
    pub(super) tuning: bool,
    pub(super) native_queue_pending: bool,
    pub(super) steers: bool,
    pub(super) queue: Vec<QueueItem>,
    pub(super) suggestion: Option<String>,
    pub(super) commands: Vec<SessionCommand>,
    pub(super) models: Vec<ModelInfo>,
    pub(super) permission_mode: Option<String>,
    pub(super) sandbox: Option<String>,
    pub(super) permission_modes: Vec<PermissionModeChoice>,
    pub(super) controls: Vec<ControlKind>,
    pub(super) store_error: Option<String>,
    pub(super) for_draft: bool,
    pub(super) resume_lost: bool,
    pub(super) recovered: usize,
    pub(super) wants_listing: bool,
    pub(super) titling: bool,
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
        }
    }
}

/// A digest as a window holds it: with what a view lends of it in core
/// types.
pub(super) struct HeldDigest {
    pub(super) digest: Digest,
    pub(super) pending: Vec<PendingDecision>,
    pub(super) turn: Turn,
}

impl HeldDigest {
    /// `boot` is the Engine's clock zero on this side.
    pub(super) fn of(digest: Digest, boot: Instant) -> Self {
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

/// An open Thread's facts, read through `Cockpit::thread`. Every accessor
/// hands back a borrow of the Cockpit itself (`'a`), so a caller keeps the
/// facts it read after the handle is gone.
#[derive(Clone, Copy)]
pub struct ThreadView<'a> {
    pub(super) thread: ThreadId,
    pub(super) history: &'a Follower,
    pub(super) facts: &'a Facts,
    /// The digest's answers, while this window does not hold the Activity.
    pub(super) stand_in: Option<&'a HeldDigest>,
    pub(super) digest: Option<&'a Digest>,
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

    /// Who is in the Thread and how each Subject stands. Of a Transcript it
    /// has only the newest page: what a Pane draws is `drawn`.
    pub fn activity(&self) -> ActivityView<'a> {
        self.history.reader().view()
    }

    /// The rows a Pane draws of `subject`: those around where it looks
    /// (`Cockpit::look`), none between them missing. Until its history is here
    /// nothing says that it starts there. `None`: what it drew last stands.
    pub fn drawn(&self, subject: &Subject) -> Option<Drawn<'a>> {
        let drawn = self.history.reader().drawn(subject)?;
        Some(Drawn { starts: drawn.starts && self.history_loaded(), ..drawn })
    }

    /// Every row of `subject`'s history that says something, whether this
    /// window holds it or not: what decides which rows there are to act on.
    pub fn rows(&self, subject: &Subject) -> Vec<Row<'a>> {
        let subject = self.activity().subject(subject);
        subject.map_or(Vec::new(), |subject| subject.rows())
    }

    /// Those of them that `names` spans, whole, where this window holds every
    /// one. `Cockpit::read_rows` has the rest.
    pub fn rows_of(&self, subject: &Subject, names: &RangeInclusive<BlockId>) -> Option<Vec<&'a Block>> {
        self.history.reader().rows_of(subject, names)
    }

    /// Another whenever `drawn` or `timing` of `subject` may say otherwise.
    pub fn presentation_revision(&self, subject: &Subject) -> (u64, u64, u64) {
        let subject = self.activity().subject(subject);
        let (rows, timings) = subject.map_or((0, 0), |subject| subject.presentation_revision());
        (rows, timings, self.history.paged())
    }

    /// Whether nothing was ever said in it, and this window knows that.
    pub fn is_blank(&self) -> bool {
        let main = self.activity().main();
        self.history_loaded() && main.is_whole() && main.transcript().blocks().is_empty()
    }

    /// Whether it still offers adopting a CLI session: at rest, and no
    /// conversation in it yet. One predicate for every surface that opens the
    /// door, so no two can disagree.
    pub fn offers_import(&self) -> bool {
        self.history_loaded() && self.activity().main().is_whole() && self.transcript().offers_import()
    }

    /// How long `call` of `subject` took, or since when it runs. `None`: it
    /// was never measured.
    pub fn timing(&self, subject: &Subject, call: &str) -> Option<ToolTiming> {
        self.history.reader().timing(subject, call)
    }

    /// Whether the last rows of `subject` are still on their way, so that what
    /// `drawn` has says nothing of them.
    pub fn awaits(&self, subject: &Subject) -> bool {
        let held = self.activity().subject(subject).is_some_and(|it| it.retained());
        self.history_unread().is_none() && !(self.history_loaded() && held)
    }

    /// Why some of its history is not here, while it cannot be read.
    pub fn history_unread(&self) -> Option<&'a str> {
        self.history.unread()
    }

    pub fn store_error(&self) -> Option<&'a str> {
        self.facts.store_error.as_deref()
    }

    pub fn transcript(&self) -> &'a Transcript {
        self.activity().main().transcript()
    }

    /// Whether this window has the end of the Thread's history: it streams it
    /// only once it draws the Thread, so until then there is none.
    pub fn history_loaded(&self) -> bool {
        self.history.is_opened()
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

    pub fn snooze(&self) -> Option<ferrite_core::snooze::Snooze> {
        self.facts.snooze
    }

    /// What every window reads of this Thread away from its Transcript —
    /// its Wall card, counts and finish — as the Server last sent it, else,
    /// before the first comes, folded here from what the window holds.
    pub fn digest(&self) -> Cow<'a, Digest> {
        match self.digest {
            Some(digest) => Cow::Borrowed(digest),
            None => Cow::Owned(Digest::of(
                self.thread,
                self.activity(),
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
            None => self.activity().decisions(),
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
            None => self.activity().main().prompt_title(),
        }
    }

    /// How many Subagents the Thread has.
    pub fn subagents(&self) -> usize {
        match self.stand_in {
            Some(held) => held.digest.subagents,
            None => self.activity().children().len(),
        }
    }

    /// The turn of the Subject a Pane shows: its own while this window holds
    /// the Activity, else Main's from the digest. `None` for a Subject the
    /// Thread does not hold.
    pub fn subject_turn(&self, subject: &Subject) -> Option<Turn> {
        match self.stand_in {
            Some(held) => Some(held.turn.clone()),
            None => self
                .activity()
                .subject(subject)
                .map(|subject| Turn::of(subject.transcript())),
        }
    }

    /// How many Subagents work.
    pub fn working_descendants(&self) -> usize {
        match self.stand_in {
            Some(held) => held.digest.working_descendants,
            None => self.activity().working_descendants(),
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
            None => self.activity().main().busy(),
        }
    }

    /// Whether work goes on behind Main: its Subagents, its transcript's
    /// background tasks, or a PR watch that holds the Thread.
    pub fn background_work(&self) -> bool {
        match self.stand_in {
            Some(held) => held.digest.background_work,
            None => self.activity().background_work(),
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
            None => self.activity().main_operator_turn(),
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

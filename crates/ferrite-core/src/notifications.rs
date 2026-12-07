//! Notifications: when a Thread's Main has stopped working for good.
//!
//! One deep module behind one question — *does this Thread need the
//! operator back?* — fed only by what the provider adapters already
//! normalised into `Activity`: Main's turn ends, Main's busy state, and
//! every child's status. No provider JSON, no clock of its own (the
//! Cockpit hands it `now`), no window.
//!
//! The rule: a Notice is born when a live Main turn ends and no descendant
//! or background task (a shell, a monitor) is still working or awaiting
//! permission. A Main that ended its turn while either runs is
//! **deferred** — a Claude Main with busy background agents
//! will be resumed by their completions, and a Codex parent waiting on
//! `wait` never ended its turn at all. The deferral resolves when Main is
//! resumed (the Notice waits for that turn's end) or, if the provider
//! never resumes it, a short grace after the last child settles.
//!
//! A Notice is *unread* until the operator lands on its Thread or opens
//! it from the bell; an unread Notice is what makes a Pane ask for
//! attention. Interrupts never notify: the operator did that themselves.
//! A held prompt going out at turn end never notifies either: the
//! operator queued more work and is not waiting for this one.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant, SystemTime};

use crate::activity::{ActivityView, AgentStatus, DecisionHandle, Subject};
use crate::protocol::WireNotice;
use crate::{DecisionKind, ThreadId, TurnOutcome};

/// How long Main may sit idle after its last child settles before the
/// deferral concludes that no provider is going to resume it.
pub const DEFAULT_GRACE: Duration = Duration::from_secs(3);

/// How many Notices are remembered, newest kept.
const CAPACITY: usize = 100;

/// A Notice's identity: monotonic per launch, so "newer than" is an
/// ordering the window can keep a watermark against.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct NoticeId(u64);

impl NoticeId {
    pub fn get(self) -> u64 {
        self.0
    }

    /// A NoticeId from its number — for a window mapping an element id
    /// back to the Notice it stood for; `Notifications` mints the real ones.
    pub fn from_u64(id: u64) -> Self {
        Self(id)
    }
}

/// One "Main finished" fact, for the bell, a toast, and the Pane's ring.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Notice {
    pub id: NoticeId,
    pub thread: ThreadId,
    /// How the turn ended: completed, or the provider's own error. Never
    /// `Interrupted` — see the module doc.
    pub outcome: TurnOutcome,
    pub at: SystemTime,
    /// False until the operator saw it: landed on the Thread, or opened
    /// it from the bell.
    pub read: bool,
}

/// Identity of one live request. The handle scopes the provider's request
/// serial to its Session generation; the Thread scopes it to one Activity.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct DecisionNoticeId {
    pub thread: ThreadId,
    pub handle: DecisionHandle,
}

/// The small distinction a notification surface needs before it opens the
/// real Decision from Activity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RequestKind {
    Question,
    Permission,
}

/// An unread live Decision asking for the operator. Its actionable data stays
/// in Activity; this record only owns attention and read state.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DecisionNotice {
    pub id: DecisionNoticeId,
    pub subject: Option<Subject>,
    pub kind: RequestKind,
    pub read: bool,
    /// When the request was first seen: what its age in the bell counts
    /// from, and — with `seq` — the order the Needs-you queue answers in.
    pub at: SystemTime,
    /// Arrival order across every Thread: the first request raised is the
    /// first answered (`Cockpit::needs_you`).
    pub seq: u64,
    dismissed: bool,
}

/// One frame's facts about one Thread, as the Cockpit folded them.
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    pub activity: ActivityView<'a>,
    /// A live Main turn ended this frame — the provider's own turn end,
    /// operator-prompted or autonomous.
    pub settled: bool,
    /// A held prompt went out on that turn end: the operator queued more
    /// work, so this Thread is not one they are waiting on.
    pub resumed: bool,
    /// A Delegate it started is open, or its ending is still to wake the
    /// agent (`Delegates::holding`): the work is not finished.
    pub delegated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Phase {
    /// Nothing owed.
    Quiet,
    /// Main is at work (or the operator's prompt is out).
    Working,
    /// Main's turn ended while descendants were still working.
    Deferred,
    /// Every descendant has settled and Main is idle: waiting out the
    /// grace for a provider that resumes Main on its own.
    Grace(#[serde(with = "crate::clock::carried")] Instant),
}

/// A restart carries them whole (`Serialize`): the boot goes on, and so do
/// its Notices' ids, which a window keeps a watermark against.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Notifications {
    notices: VecDeque<Notice>,
    #[serde(with = "by_id")]
    decisions: BTreeMap<DecisionNoticeId, DecisionNotice>,
    phases: BTreeMap<ThreadId, Phase>,
    next: u64,
    /// The last request's arrival number (`DecisionNotice::seq`).
    raised: u64,
    grace: Duration,
}

/// The Decision notices as a list: each holds its id, and a JSON key is a
/// string.
mod by_id {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serializer};

    use super::{DecisionNotice, DecisionNoticeId};

    pub(super) fn serialize<S: Serializer>(
        decisions: &BTreeMap<DecisionNoticeId, DecisionNotice>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(decisions.values())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<DecisionNoticeId, DecisionNotice>, D::Error> {
        let decisions = Vec::<DecisionNotice>::deserialize(deserializer)?;
        Ok(decisions
            .into_iter()
            .map(|decision| (decision.id.clone(), decision))
            .collect())
    }
}

impl Default for Notifications {
    fn default() -> Self {
        Self::with_grace(DEFAULT_GRACE)
    }
}

impl Notifications {
    pub fn with_grace(grace: Duration) -> Self {
        Self {
            notices: VecDeque::new(),
            decisions: BTreeMap::new(),
            phases: BTreeMap::new(),
            next: 0,
            raised: 0,
            grace,
        }
    }

    /// Fold one Thread's frame. The Notice born this frame, if one was.
    pub fn observe(
        &mut self,
        thread: ThreadId,
        frame: Frame<'_>,
        now: Instant,
    ) -> Option<NoticeId> {
        let view = frame.activity;
        if !view.connected() {
            self.disconnect(thread);
            return None;
        }
        self.observe_decisions(thread, view);
        let main = view.main();
        let busy = main.busy() || view.main_operator_turn();
        // A child awaiting a Decision is unfinished even though it is
        // Waiting rather than Working. Retained history is never live work.
        let unfinished = !view.pending_decisions().is_empty()
            || view.background_work()
            || frame.delegated
            || view.children().iter().any(|child| {
                child.fresh()
                    && matches!(
                        child.status(),
                        AgentStatus::Pending | AgentStatus::Working | AgentStatus::Waiting
                    )
            });
        let phase = self.phases.entry(thread).or_insert(Phase::Quiet);
        let settle = |outcome: Option<&TurnOutcome>| {
            // A provider that says the turn ended but reports Main as
            // still busy is mid-handover; an interrupt is the operator's
            // own act and never news to them.
            match outcome {
                Some(TurnOutcome::Interrupted) | None => None,
                Some(outcome) => Some(outcome.clone()),
            }
        };
        // One frame folds many provider events: a turn that ended and a
        // next turn that began inside it read as a resume, and the finish
        // is that next turn's to report.
        let born = match *phase {
            Phase::Quiet | Phase::Working => {
                if frame.settled && !frame.resumed && !busy {
                    if !unfinished {
                        *phase = Phase::Quiet;
                        settle(main.last_outcome())
                    } else {
                        *phase = Phase::Deferred;
                        None
                    }
                } else {
                    if busy || frame.resumed {
                        *phase = Phase::Working;
                    }
                    None
                }
            }
            Phase::Deferred => {
                if busy {
                    *phase = Phase::Working;
                } else if !unfinished {
                    *phase = Phase::Grace(now);
                }
                None
            }
            Phase::Grace(since) => {
                if busy {
                    *phase = Phase::Working;
                    None
                } else if unfinished {
                    *phase = Phase::Deferred;
                    None
                } else if frame.settled || now.saturating_duration_since(since) >= self.grace {
                    *phase = Phase::Quiet;
                    settle(main.last_outcome())
                } else {
                    None
                }
            }
        };
        Some(self.push(thread, born?))
    }

    /// Fixtures only (the parity scenes): a Notice for `thread`, born now —
    /// the news of a turn a fixture's script cannot end without drawing its
    /// turn stamp.
    pub fn fixture_push(&mut self, thread: ThreadId, outcome: TurnOutcome) -> NoticeId {
        self.push(thread, outcome)
    }

    fn push(&mut self, thread: ThreadId, outcome: TurnOutcome) -> NoticeId {
        self.next += 1;
        let id = NoticeId(self.next);
        self.notices.push_back(Notice {
            id,
            thread,
            outcome,
            at: crate::clock::system_time(),
            read: false,
        });
        while self.notices.len() > CAPACITY {
            self.notices.pop_front();
        }
        id
    }

    fn observe_decisions(&mut self, thread: ThreadId, view: ActivityView<'_>) {
        let live: BTreeSet<_> = view
            .pending_decisions()
            .iter()
            .map(|pending| DecisionNoticeId {
                thread,
                handle: pending.handle.clone(),
            })
            .collect();
        self.decisions
            .retain(|id, _| id.thread != thread || live.contains(id));
        for pending in view.pending_decisions() {
            let id = DecisionNoticeId {
                thread,
                handle: pending.handle.clone(),
            };
            let notice = self
                .decisions
                .entry(id.clone())
                .or_insert_with(|| DecisionNotice {
                    id,
                    subject: pending.subject.clone(),
                    kind: if matches!(
                        pending.decision.kind,
                        DecisionKind::Questions(_) | DecisionKind::Form { .. }
                    ) {
                        RequestKind::Question
                    } else {
                        RequestKind::Permission
                    },
                    read: false,
                    at: crate::clock::system_time(),
                    seq: {
                        self.raised += 1;
                        self.raised
                    },
                    dismissed: false,
                });
            notice.subject = pending.subject.clone();
        }
    }

    /// Every Notice, newest first.
    pub fn notices(&self) -> impl Iterator<Item = &Notice> {
        self.notices.iter().rev()
    }

    /// The Notices newer than `after` (all of them for `None`), oldest
    /// first — what a window presents once and then moves its watermark
    /// past.
    pub fn since(&self, after: Option<NoticeId>) -> impl Iterator<Item = &Notice> {
        self.notices
            .iter()
            .filter(move |notice| after.is_none_or(|after| notice.id > after))
    }

    pub fn newest(&self) -> Option<NoticeId> {
        self.notices.back().map(|notice| notice.id)
    }

    pub fn get(&self, id: NoticeId) -> Option<&Notice> {
        self.notices.iter().find(|notice| notice.id == id)
    }

    pub fn unread(&self) -> usize {
        self.notices.iter().filter(|notice| !notice.read).count()
            + self
                .decisions
                .values()
                .filter(|notice| !notice.read && !notice.dismissed)
                .count()
    }

    /// Does this Thread hold an unread Notice — should its Pane ask for
    /// the operator's eye?
    pub fn attention(&self, thread: ThreadId) -> bool {
        self.notices
            .iter()
            .any(|notice| notice.thread == thread && !notice.read)
            || self
                .decisions
                .values()
                .any(|notice| notice.id.thread == thread && !notice.read && !notice.dismissed)
    }

    /// The operator opened this Notice: it is read, and its Thread is
    /// where they want to land.
    pub fn open(&mut self, id: NoticeId) -> Option<ThreadId> {
        let notice = self.notices.iter_mut().find(|notice| notice.id == id)?;
        notice.read = true;
        Some(notice.thread)
    }

    /// The operator landed on this Thread: everything it had to say is
    /// seen.
    pub fn acknowledge(&mut self, thread: ThreadId) -> bool {
        self.acknowledge_subject(thread, &Subject::Main)
    }

    /// The operator is viewing this Subject. Completion Notices belong to the
    /// whole Thread; live Decisions are read only when their own Subject is
    /// visible.
    pub fn acknowledge_subject(&mut self, thread: ThreadId, subject: &Subject) -> bool {
        let mut changed = false;
        for notice in self.notices.iter_mut() {
            if notice.thread == thread && !notice.read {
                notice.read = true;
                changed = true;
            }
        }
        for notice in self.decisions.values_mut() {
            if notice.id.thread == thread
                && notice.subject.as_ref() == Some(subject)
                && !notice.read
            {
                notice.read = true;
                changed = true;
            }
        }
        changed
    }

    /// Claude's `Mark as unread`: the Thread's newest Notice is unread
    /// again, so the Thread asks for the operator's eye until it is next
    /// seen. False when it holds no Notice, or already an unread one.
    pub fn mark_unread(&mut self, thread: ThreadId) -> bool {
        if self.attention(thread) {
            return false;
        }
        match self
            .notices
            .iter_mut()
            .rev()
            .find(|notice| notice.thread == thread)
        {
            Some(notice) => {
                notice.read = false;
                true
            }
            None => false,
        }
    }

    /// Whether `mark_unread` would mark anything.
    pub fn can_mark_unread(&self, thread: ThreadId) -> bool {
        !self.attention(thread) && self.notices.iter().any(|notice| notice.thread == thread)
    }

    pub fn dismiss(&mut self, id: NoticeId) -> bool {
        let before = self.notices.len();
        self.notices.retain(|notice| notice.id != id);
        before != self.notices.len()
    }

    pub fn clear(&mut self) {
        self.notices.clear();
        for notice in self.decisions.values_mut() {
            notice.dismissed = true;
        }
    }

    /// The bell's `mark all read`: every Notice and every live request is
    /// read. Nothing is removed — the rows stay, their titles drop from
    /// unread to plain, and the badge clears.
    pub fn mark_all_read(&mut self) {
        for notice in self.notices.iter_mut() {
            notice.read = true;
        }
        for notice in self.decisions.values_mut() {
            notice.read = true;
        }
    }

    /// The bell's badge: live requests nobody has read or dismissed yet.
    /// A finished turn, failed or not, never counts — only what waits on
    /// the operator.
    pub fn unread_requests(&self) -> usize {
        self.decisions
            .values()
            .filter(|notice| !notice.read && !notice.dismissed)
            .count()
    }

    /// Fixtures only (the parity scenes): date every record about `thread`
    /// at `at`, so a scene's ages read as the prototype's (`2m`, `9m`).
    pub fn fixture_backdate(&mut self, thread: ThreadId, at: SystemTime) {
        for notice in self.notices.iter_mut() {
            if notice.thread == thread {
                notice.at = at;
            }
        }
        for notice in self.decisions.values_mut() {
            if notice.id.thread == thread {
                notice.at = at;
            }
        }
    }

    /// Every live Decision attention record, ordered by its stable key.
    pub fn decisions(&self) -> impl Iterator<Item = &DecisionNotice> {
        self.decisions.values().filter(|notice| !notice.dismissed)
    }

    /// A Thread's oldest live request, dismissed or not: when it started
    /// waiting on the operator, and what it waits for. The Needs-you queue
    /// orders by it (`Cockpit::needs_you`).
    pub fn first_request(&self, thread: ThreadId) -> Option<&DecisionNotice> {
        self.decisions
            .values()
            .filter(|notice| notice.id.thread == thread)
            .min_by_key(|notice| notice.seq)
    }

    pub fn decision(&self, id: &DecisionNoticeId) -> Option<&DecisionNotice> {
        self.decisions.get(id).filter(|notice| !notice.dismissed)
    }

    /// Opening a request marks it read and returns its owning Thread. The
    /// Cockpit owns navigation and obtains the actionable request from Activity.
    pub fn open_decision(&mut self, id: &DecisionNoticeId) -> Option<ThreadId> {
        let notice = self
            .decisions
            .get_mut(id)
            .filter(|notice| !notice.dismissed)?;
        notice.read = true;
        Some(notice.id.thread)
    }

    /// Hide this live request, retaining its identity until it resolves so
    /// the next pump cannot notify for it again.
    pub fn dismiss_decision(&mut self, id: &DecisionNoticeId) -> bool {
        let Some(notice) = self.decisions.get_mut(id) else {
            return false;
        };
        let changed = !notice.dismissed;
        notice.dismissed = true;
        changed
    }

    /// Every Notice and live request, as a window's copy is built from
    /// them (ADR 0025).
    pub fn to_wire(&self) -> Vec<WireNotice> {
        let finished = self.notices.iter().map(|notice| WireNotice::Finished {
            id: notice.id.0,
            thread: notice.thread,
            outcome: (&notice.outcome).into(),
            at_ms: epoch_ms(notice.at),
            read: notice.read,
        });
        let requests = self.decisions.values().map(|notice| WireNotice::Request {
            thread: notice.id.thread,
            handle: (&notice.id.handle).into(),
            subject: notice.subject.as_ref().map(Into::into),
            question: notice.kind == RequestKind::Question,
            read: notice.read,
            at_ms: epoch_ms(notice.at),
            seq: notice.seq,
            dismissed: notice.dismissed,
        });
        finished.chain(requests).collect()
    }

    /// A window's read-only copy of the Server's Notices: it answers every
    /// question the bell and the Needs-you queue ask, and folds nothing.
    pub fn from_wire(wire: &[WireNotice]) -> Self {
        let mut notifications = Self::default();
        for notice in wire {
            match notice {
                WireNotice::Finished {
                    id,
                    thread,
                    outcome,
                    at_ms,
                    read,
                } => {
                    let Ok(outcome) = outcome.try_into() else {
                        continue;
                    };
                    notifications.notices.push_back(Notice {
                        id: NoticeId(*id),
                        thread: *thread,
                        outcome,
                        at: at_epoch_ms(*at_ms),
                        read: *read,
                    });
                }
                WireNotice::Request {
                    thread,
                    handle,
                    subject,
                    question,
                    read,
                    at_ms,
                    seq,
                    dismissed,
                } => {
                    let id = DecisionNoticeId {
                        thread: *thread,
                        handle: handle.into(),
                    };
                    notifications.decisions.insert(
                        id.clone(),
                        DecisionNotice {
                            id,
                            subject: subject.as_ref().and_then(|subject| subject.try_into().ok()),
                            kind: if *question {
                                RequestKind::Question
                            } else {
                                RequestKind::Permission
                            },
                            read: *read,
                            at: at_epoch_ms(*at_ms),
                            seq: *seq,
                            dismissed: *dismissed,
                        },
                    );
                }
                WireNotice::Unknown => {}
            }
        }
        notifications
    }

    /// The live Session ended: discard any deferred finish, but keep its
    /// existing Notices so the operator can still open the parked Thread.
    pub fn disconnect(&mut self, thread: ThreadId) {
        self.phases.remove(&thread);
        self.decisions.retain(|id, _| id.thread != thread);
    }

    /// The Thread is gone: nothing about it is worth keeping.
    pub fn forget(&mut self, thread: ThreadId) {
        self.notices.retain(|notice| notice.thread != thread);
        self.disconnect(thread);
    }
}

fn epoch_ms(at: SystemTime) -> u64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

fn at_epoch_ms(ms: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_millis(ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::{
        Activity, ActivityEvent, ActivityInput, ActivityUpdate, AgentInfo, AgentKey, AgentStatus,
        Subject,
    };
    use crate::provider::Provider;
    use crate::transcript::Input;
    use crate::SessionEvent;

    /// A Thread's Activity driven the way the Cockpit's pump drives it:
    /// every apply is followed by an observe that carries the update's
    /// settle flag, so the frames are exactly the pump's frames.
    struct Bench {
        activity: Activity,
        notifications: Notifications,
        thread: ThreadId,
        now: Instant,
        held: bool,
        delegated: bool,
    }

    impl Bench {
        fn new(grace: Duration) -> Self {
            let mut activity = Activity::default();
            activity.apply(ActivityInput::Connect { generation: 7 });
            Self {
                activity,
                notifications: Notifications::with_grace(grace),
                thread: ThreadId::new(1),
                now: Instant::now(),
                held: false,
                delegated: false,
            }
        }

        fn frame(&mut self, applied: ActivityUpdate) -> Option<NoticeId> {
            let resumed = std::mem::take(&mut self.held);
            self.notifications.observe(
                self.thread,
                Frame {
                    activity: self.activity.view(),
                    settled: applied.main_settled,
                    resumed,
                    delegated: self.delegated,
                },
                self.now,
            )
        }

        fn main(&mut self, input: Input) -> Option<NoticeId> {
            let applied = self.activity.apply(ActivityInput::Main {
                input,
                at: self.now,
            });
            self.frame(applied)
        }

        fn event(&mut self, event: ActivityEvent) -> Option<NoticeId> {
            let applied = self.activity.apply(ActivityInput::Observe {
                generation: 7,
                event,
                at: self.now,
            });
            self.frame(applied)
        }

        /// A quiet frame: the pump ran, nothing arrived.
        fn idle(&mut self) -> Option<NoticeId> {
            self.frame(ActivityUpdate::default())
        }

        fn wait(&mut self, by: Duration) -> Option<NoticeId> {
            self.now += by;
            self.idle()
        }

        fn prompt(&mut self) {
            assert_eq!(self.main(Input::Prompt("go".into())), None);
        }

        fn stream(&mut self) {
            assert_eq!(
                self.main(Input::Event(SessionEvent::TextDelta { text: "…".into() })),
                None
            );
        }

        fn turn_ended(&mut self, outcome: TurnOutcome) -> Option<NoticeId> {
            self.main(Input::Event(SessionEvent::TurnEnded {
                outcome,
                cost_usd: None,
            }))
        }

        fn child(&mut self, name: &str) -> AgentKey {
            let key = AgentKey::new(Provider::Claude, "root", name);
            let mut info = AgentInfo::new(key.clone());
            info.parent = Some(Subject::Main);
            assert_eq!(self.event(ActivityEvent::Discovered(info)), None);
            assert_eq!(
                self.event(ActivityEvent::Status {
                    key: key.clone(),
                    state: AgentStatus::Working,
                }),
                None
            );
            key
        }

        fn child_done(&mut self, key: &AgentKey) -> Option<NoticeId> {
            self.event(ActivityEvent::Status {
                key: key.clone(),
                state: AgentStatus::Idle,
            })
        }

        /// A background shell of Main's: its status as the provider
        /// reports it.
        fn shell(&mut self, status: crate::progress::TaskStatus) -> Option<NoticeId> {
            self.main(Input::Event(SessionEvent::Progress {
                event: crate::progress::ProgressEvent::Background {
                    id: "shell".into(),
                    label: "sleep 60".into(),
                    status,
                    detail: String::new(),
                },
            }))
        }
    }

    fn done() -> TurnOutcome {
        TurnOutcome::Completed
    }

    #[test]
    fn a_turn_that_ends_with_no_children_working_notifies_at_once() {
        let mut b = Bench::new(DEFAULT_GRACE);
        b.prompt();
        b.stream();
        let id = b.turn_ended(done()).expect("the turn end is the news");
        let notice = b.notifications.get(id).unwrap();
        assert_eq!(notice.thread, b.thread);
        assert_eq!(notice.outcome, TurnOutcome::Completed);
        assert!(!notice.read);
        assert!(b.notifications.attention(b.thread));
        assert_eq!(b.notifications.unread(), 1);
        // Quiet frames afterwards say nothing new.
        assert_eq!(b.idle(), None);
        assert_eq!(b.wait(Duration::from_secs(60)), None);
    }

    #[test]
    fn a_failed_turn_notifies_with_the_providers_error_and_an_interrupt_never_does() {
        let mut b = Bench::new(DEFAULT_GRACE);
        b.prompt();
        let id = b
            .turn_ended(TurnOutcome::Error("rate limited".into()))
            .expect("a failure is news");
        assert_eq!(
            b.notifications.get(id).unwrap().outcome,
            TurnOutcome::Error("rate limited".into())
        );

        b.prompt();
        b.stream();
        assert_eq!(
            b.turn_ended(TurnOutcome::Interrupted),
            None,
            "esc is the operator's own act"
        );
        assert_eq!(b.notifications.unread(), 1);
    }

    #[test]
    fn a_turn_end_that_sends_a_held_prompt_is_not_a_finish() {
        let mut b = Bench::new(DEFAULT_GRACE);
        b.prompt();
        b.stream();
        // The pump delivers the held prompt in the same frame the turn
        // ends; the operator queued more work and waits for *that*.
        b.held = true;
        assert_eq!(b.turn_ended(done()), None);
        b.stream();
        let id = b.turn_ended(done());
        assert!(id.is_some(), "the held prompt's own turn end is the finish");
    }

    #[test]
    fn a_turn_end_with_children_working_waits_for_them_and_for_mains_resume() {
        let mut b = Bench::new(DEFAULT_GRACE);
        b.prompt();
        let alpha = b.child("alpha");
        let beta = b.child("beta");
        // Claude: Main's own result arrives while both background agents
        // run. Not a finish.
        assert_eq!(b.turn_ended(done()), None);
        assert!(!b.notifications.attention(b.thread));
        // Alpha finishes; the provider resumes Main for it (the per-turn
        // init marks Main working before the API answers) …
        assert_eq!(b.child_done(&alpha), None);
        b.stream();
        // … and that autonomous turn ends with beta still at work.
        let applied = b.activity.apply(ActivityInput::Observe {
            generation: 7,
            event: ActivityEvent::BackgroundTurnEnded {
                outcome: done(),
                cost_usd: None,
            },
            at: b.now,
        });
        assert!(applied.main_settled);
        assert_eq!(b.frame(applied), None, "beta is still working");
        // Beta finishes and Main is resumed once more; *that* turn's end
        // is the finish, with no grace to wait out.
        assert_eq!(b.child_done(&beta), None);
        b.stream();
        let applied = b.activity.apply(ActivityInput::Observe {
            generation: 7,
            event: ActivityEvent::BackgroundTurnEnded {
                outcome: done(),
                cost_usd: None,
            },
            at: b.now,
        });
        assert!(b.frame(applied).is_some());
        assert_eq!(b.notifications.unread(), 1);
    }

    /// A background shell is work, as a Subagent is: Main ending its turn
    /// while one runs is not a finish, and the shell ending is.
    #[test]
    fn a_turn_end_with_a_background_shell_running_waits_for_it() {
        use crate::progress::TaskStatus;
        let mut b = Bench::new(Duration::from_secs(3));
        b.prompt();
        b.stream();
        assert_eq!(b.shell(TaskStatus::Working), None);
        assert_eq!(b.turn_ended(done()), None, "the shell still runs");
        assert!(!b.notifications.attention(b.thread));
        assert_eq!(b.wait(Duration::from_secs(60)), None, "however long it runs");
        assert_eq!(b.shell(TaskStatus::Completed), None, "the grace starts now");
        assert!(
            b.wait(Duration::from_secs(4)).is_some(),
            "nobody resumed Main"
        );
    }

    /// T3 holds a watched thread's completion while its watch is awaited
    /// (ADR 0046): the Notice waits for the watch to let go, not for the
    /// Session, which a watch never keeps.
    #[test]
    fn a_turn_end_with_a_pr_watch_holding_waits_until_it_lets_go() {
        use crate::pull_request::{WatchedPr, Watching};
        let watching = |holds| Watching {
            prs: vec![WatchedPr {
                url: "https://github.com/o/r/pull/48".into(),
                number: 48,
                holds,
            }],
            wake_waiting: false,
        };
        let mut b = Bench::new(Duration::from_secs(3));
        b.prompt();
        b.stream();
        b.activity.set_watching(watching(true));
        let view = b.activity.view();
        assert!(view.background_work() && !view.running_behind());
        assert_eq!(b.turn_ended(done()), None, "the watch holds the Thread");
        assert_eq!(b.wait(Duration::from_secs(600)), None, "however long checks run");
        b.activity.set_watching(watching(false));
        assert_eq!(b.idle(), None, "every check finished: the grace starts now");
        assert!(b.wait(Duration::from_secs(4)).is_some(), "nobody woke Main");
    }

    #[test]
    fn a_provider_that_never_resumes_main_notifies_after_the_grace() {
        let grace = Duration::from_secs(3);
        let mut b = Bench::new(grace);
        b.prompt();
        let child = b.child("worker");
        assert_eq!(b.turn_ended(done()), None);
        assert_eq!(b.child_done(&child), None, "the grace starts now");
        assert_eq!(
            b.wait(Duration::from_secs(2)),
            None,
            "still inside the grace"
        );
        assert!(
            b.wait(Duration::from_secs(2)).is_some(),
            "nobody resumed Main"
        );
        assert_eq!(b.wait(Duration::from_secs(60)), None, "and only once");
    }

    #[test]
    fn a_resume_inside_the_grace_cancels_it_until_that_turn_ends() {
        let mut b = Bench::new(Duration::from_secs(3));
        b.prompt();
        let child = b.child("worker");
        assert_eq!(b.turn_ended(done()), None);
        assert_eq!(b.child_done(&child), None);
        assert_eq!(b.wait(Duration::from_secs(1)), None);
        // Main streams again inside the grace: the finish is that turn's.
        b.stream();
        assert_eq!(b.wait(Duration::from_secs(10)), None, "Main is at work");
        assert!(b.turn_ended(done()).is_some());
    }

    #[test]
    fn an_unfinished_child_at_the_grace_holds_the_deferral() {
        for state in [
            AgentStatus::Working,
            AgentStatus::Pending,
            AgentStatus::Waiting,
        ] {
            let mut b = Bench::new(Duration::from_secs(3));
            b.prompt();
            let first = b.child("first");
            assert_eq!(b.turn_ended(done()), None);
            assert_eq!(b.child_done(&first), None);
            // The provider reports another child during the grace, even
            // if it is waiting and no Decision has been attributed yet.
            let key = AgentKey::new(Provider::Claude, "root", "second");
            let mut info = AgentInfo::new(key.clone());
            info.parent = Some(Subject::Main);
            assert_eq!(b.event(ActivityEvent::Discovered(info)), None);
            assert_eq!(
                b.event(ActivityEvent::Status {
                    key: key.clone(),
                    state
                }),
                None
            );
            assert_eq!(b.wait(Duration::from_secs(10)), None, "{state:?}");
            assert_eq!(b.child_done(&key), None);
            assert!(b.wait(Duration::from_secs(4)).is_some());
        }
    }

    #[test]
    fn an_open_delegate_holds_the_deferral_until_it_is_told() {
        let mut b = Bench::new(Duration::from_secs(3));
        b.prompt();
        b.delegated = true;
        assert_eq!(b.turn_ended(done()), None, "a Delegate is open");
        assert_eq!(b.wait(Duration::from_secs(10)), None);
        b.delegated = false;
        assert_eq!(b.wait(Duration::from_secs(1)), None, "the grace runs first");
        assert!(b.wait(Duration::from_secs(4)).is_some());
    }

    #[test]
    fn a_subagent_finishing_is_never_news_on_its_own() {
        let mut b = Bench::new(Duration::from_millis(1));
        b.prompt();
        b.stream();
        let child = b.child("helper");
        assert_eq!(b.child_done(&child), None, "Main is still at work");
        assert_eq!(b.wait(Duration::from_secs(10)), None);
        assert!(b.turn_ended(done()).is_some());
    }

    #[test]
    fn reading_is_by_thread_or_by_notice_and_attention_follows_the_unread() {
        let mut b = Bench::new(DEFAULT_GRACE);
        b.prompt();
        let first = b.turn_ended(done()).unwrap();
        b.prompt();
        let second = b.turn_ended(done()).unwrap();
        assert_eq!(b.notifications.unread(), 2);
        assert!(b.notifications.attention(b.thread));
        // Newest first for the bell; oldest first past a watermark.
        let listed: Vec<_> = b.notifications.notices().map(|n| n.id).collect();
        assert_eq!(listed, vec![second, first]);
        let fresh: Vec<_> = b.notifications.since(Some(first)).map(|n| n.id).collect();
        assert_eq!(fresh, vec![second]);
        assert_eq!(b.notifications.newest(), Some(second));

        assert_eq!(b.notifications.open(first), Some(b.thread));
        assert_eq!(b.notifications.unread(), 1);
        assert!(
            b.notifications.attention(b.thread),
            "the second is still unread"
        );
        assert!(b.notifications.acknowledge(b.thread));
        assert!(
            !b.notifications.acknowledge(b.thread),
            "nothing left to read"
        );
        assert!(!b.notifications.attention(b.thread));
        assert_eq!(b.notifications.unread(), 0);

        assert!(b.notifications.dismiss(first));
        assert!(!b.notifications.dismiss(first));
        assert_eq!(b.notifications.notices().count(), 1);
        b.notifications.forget(b.thread);
        assert_eq!(b.notifications.notices().count(), 0);
        assert_eq!(b.notifications.open(second), None);
    }

    /// The pump folds up to 256 events a frame: a `result` and the next
    /// turn's `init` can land together. That frame is a resume, and the
    /// finish belongs to the turn that just began.
    #[test]
    fn a_settle_and_a_resume_in_one_frame_defer_to_the_new_turn() {
        let mut b = Bench::new(DEFAULT_GRACE);
        b.prompt();
        let applied = b.activity.apply(ActivityInput::Main {
            input: Input::Event(SessionEvent::TurnEnded {
                outcome: done(),
                cost_usd: None,
            }),
            at: b.now,
        });
        assert!(applied.main_settled);
        b.activity.apply(ActivityInput::Main {
            input: Input::Event(SessionEvent::Progress {
                event: crate::progress::ProgressEvent::Phase {
                    phase: crate::progress::Phase::Working,
                    detail: String::new(),
                },
            }),
            at: b.now,
        });
        assert_eq!(b.frame(applied), None, "Main is already at work again");
        assert!(b.turn_ended(done()).is_some());
    }

    #[test]
    fn a_disconnected_thread_owes_nothing() {
        let mut b = Bench::new(DEFAULT_GRACE);
        b.prompt();
        let child = b.child("worker");
        assert_eq!(b.turn_ended(done()), None);
        assert_eq!(b.child_done(&child), None);
        let applied = b.activity.apply(ActivityInput::Disconnect);
        assert_eq!(b.frame(applied), None);
        assert_eq!(b.wait(Duration::from_secs(60)), None, "the Session is gone");
    }

    /// A live request's record, as `observe_decisions` makes one.
    fn request(b: &mut Bench, thread: u64, serial: u64) -> DecisionNoticeId {
        let id = DecisionNoticeId {
            thread: ThreadId::new(thread),
            handle: DecisionHandle {
                generation: 7,
                serial,
                request_id: format!("r{serial}"),
            },
        };
        b.notifications.decisions.insert(
            id.clone(),
            DecisionNotice {
                id: id.clone(),
                subject: Some(Subject::Main),
                kind: RequestKind::Permission,
                read: false,
                at: crate::clock::system_time(),
                seq: serial,
                dismissed: false,
            },
        );
        id
    }

    /// The badge counts unread, undismissed live requests only; `mark all
    /// read` reads everything and removes nothing.
    #[test]
    fn the_badge_counts_waiting_requests_and_mark_all_read_keeps_every_row() {
        let mut b = Bench::new(DEFAULT_GRACE);
        for _ in 0..3 {
            b.prompt();
            b.turn_ended(done()).unwrap();
        }
        let first = request(&mut b, 2, 1);
        let _second = request(&mut b, 3, 2);
        let dismissed = request(&mut b, 4, 3);
        assert!(b.notifications.dismiss_decision(&dismissed));
        assert_eq!(
            b.notifications.unread_requests(),
            2,
            "2 waiting; 3 unread completions never count"
        );
        assert_eq!(b.notifications.unread(), 5);
        assert_eq!(
            b.notifications.open_decision(&first),
            Some(ThreadId::new(2))
        );
        assert_eq!(b.notifications.unread_requests(), 1);

        b.notifications.mark_all_read();
        assert_eq!(b.notifications.unread_requests(), 0);
        assert_eq!(b.notifications.unread(), 0);
        assert_eq!(b.notifications.notices().count(), 3, "nothing is removed");
        assert!(b.notifications.notices().all(|notice| notice.read));
        assert_eq!(b.notifications.decisions().count(), 2);
        assert!(b.notifications.decisions().all(|notice| notice.read));
    }

    /// A fixture can date a Thread's records for its scene.
    #[test]
    fn a_fixture_backdates_one_threads_records() {
        let mut b = Bench::new(DEFAULT_GRACE);
        b.prompt();
        b.turn_ended(done()).unwrap();
        let waiting = request(&mut b, 1, 9);
        let other = request(&mut b, 5, 10);
        let then = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        b.notifications.fixture_backdate(ThreadId::new(1), then);
        assert!(b.notifications.notices().all(|notice| notice.at == then));
        assert_eq!(b.notifications.decision(&waiting).unwrap().at, then);
        assert_ne!(b.notifications.decision(&other).unwrap().at, then);
    }

    #[test]
    fn the_store_keeps_the_newest_hundred() {
        let mut b = Bench::new(DEFAULT_GRACE);
        for _ in 0..(CAPACITY + 5) {
            b.prompt();
            b.turn_ended(done()).unwrap();
        }
        assert_eq!(b.notifications.notices().count(), CAPACITY);
        assert_eq!(
            b.notifications.newest().unwrap().get(),
            (CAPACITY + 5) as u64
        );
    }

    /// Mark as unread: the Thread's newest Notice is unread again, until it
    /// is next seen; a Thread with none, or already unread, has nothing to
    /// mark.
    #[test]
    fn mark_unread_brings_back_the_newest_notice() {
        let mut notifications = Notifications::with_grace(Duration::ZERO);
        let thread = ThreadId::new(4);
        assert!(!notifications.can_mark_unread(thread), "no Notice yet");
        assert!(!notifications.mark_unread(thread));
        notifications.fixture_push(thread, TurnOutcome::Completed);
        let newest = notifications.fixture_push(thread, TurnOutcome::Completed);
        assert!(!notifications.can_mark_unread(thread), "already unread");
        notifications.acknowledge(thread);
        assert!(notifications.can_mark_unread(thread));
        assert!(notifications.mark_unread(thread));
        assert!(notifications.attention(thread));
        assert!(!notifications.get(newest).unwrap().read);
        assert_eq!(notifications.unread(), 1, "only the newest");
        notifications.acknowledge(thread);
        assert!(!notifications.attention(thread), "seen again, read again");
    }
}

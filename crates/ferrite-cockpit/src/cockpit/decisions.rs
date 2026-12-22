//! The Decision's answer paths and keys (WP-F). One door answers an
//! approval whatever surface asked (`answer_approval_request`).
//!
//! `DecisionsView` (`ferrite_pane::decision`, ADR 0041) keeps the thread
//! rules and each Pane's forms, answers the Decision keys, and says each
//! answer a card asks for as a `DecisionEvent`, which the root hears here
//! and tells the Server. The cards (`ferrite_pane::decision::Cards`) draw
//! from a snapshot the root takes (`decision_inputs`), as values the cell
//! and the transcript draw themselves.

use super::*;
use ferrite_core::activity::{DecisionHandle, PendingDecision, Subject};
use ferrite_pane::decision::{self, ApprovalChoice, Cards, ThreadRule};
pub(crate) use ferrite_pane::decision::{DecisionEvent, DecisionKey, DecisionsView, KeyTarget};
use gpui::App;
use ferrite_core::ThreadKey;

impl CockpitView {
    /// What draws `thread`'s conversation, where its requests are asked and
    /// answered: its Pane, else the side chat tab whose fork it is.
    pub(super) fn conversation(&self, thread: ThreadKey, cx: &App) -> Option<Entity<PaneView>> {
        match self.pane_for(thread) {
            Some(index) => Some(Entity::clone(&self.panes[index])),
            None => self.panel.side_chat.read(cx).conversation(thread),
        }
    }

    /// The conversation the keyboard is in: the side chat's while it is
    /// there, else the focused Pane's.
    fn keyed_conversation(&self, window: &Window, cx: &App) -> Option<Entity<PaneView>> {
        if self.side_chat_holds_focus(window, cx) {
            return self.conversation(self.side_chat_drawn(cx)?, cx);
        }
        self.panes.get(self.focused(cx)).map(|pane| Entity::clone(pane))
    }

    pub(super) fn on_decision_event(
        &mut self,
        _: &Entity<DecisionsView>,
        event: &DecisionEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            DecisionEvent::Approve {
                thread,
                request,
                choice,
                switch,
            } => {
                let note = self.take_decision_note(*thread, &request.handle, cx);
                self.answer_approval_request(*thread, request, *choice, note, Some(window), cx);
                if let Some((mode, generation)) = switch {
                    self.run_session_control(
                        *thread,
                        *generation,
                        ferrite_core::SessionControl::SetPermissionMode { mode: mode.clone() },
                        cx,
                    );
                }
            }
            DecisionEvent::Respond {
                thread,
                handle,
                answer,
            } => self.respond_exact(*thread, handle, answer.clone(), cx),
            DecisionEvent::SendQuestions { thread, handle } => {
                self.send_question_form(*thread, handle, false, cx);
            }
            DecisionEvent::SendForm {
                thread,
                handle,
                fields,
            } => self.send_form(*thread, handle, fields, cx),
            DecisionEvent::Picked { thread, handle } => {
                self.clear_request_error(*thread, handle, cx);
                cx.notify();
            }
            DecisionEvent::SendNote { thread, handle } => {
                self.send_decision_note(*thread, handle, window, cx)
            }
            DecisionEvent::CloseNote { thread, handle } => {
                let Some(pane) = self.conversation(*thread, cx) else {
                    return;
                };
                self.close_decision_note(&pane, handle, window, cx);
            }
            DecisionEvent::Answered {
                thread,
                handle,
                answers,
                note,
            } => {
                let answer = DecisionAnswer::Questions {
                    answers: answers.clone(),
                };
                self.respond_exact(*thread, handle, answer, cx);
                if let Some(note) = note.clone().filter(|_| !self.still_waiting(*thread, handle, cx)) {
                    let _ = self.cockpit.update(cx, |cockpit, _| cockpit.queue(*thread, note));
                }
                cx.notify();
            }
        }
        self.side_chat_answered(event, window, cx);
    }

    /// A side chat's card goes once it is answered, and the keyboard may
    /// have been in it: it goes to that side chat's line, never the
    /// Thread's.
    fn side_chat_answered(&mut self, event: &DecisionEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (thread, handle) = event.request();
        if self.side_chat_drawn(cx) != Some(thread)
            || !self.side_chat_holds_focus(window, cx)
            || self.still_waiting(thread, handle, cx)
        {
            return;
        }
        if let Some(pane) = self.conversation(thread, cx) {
            window.focus(&self.note_back(&pane, cx), cx);
        }
    }
}

fn card_tail(cards: Cards) -> ferrite_pane::transcript::TranscriptTail {
    let key = cards.key();
    ferrite_pane::transcript::TranscriptTail {
        key,
        render: std::rc::Rc::new(move |window: &mut Window, cx: &mut App| -> AnyElement {
            cards
                .render(window, cx)
                .unwrap_or_else(|| div().into_any_element())
        }),
    }
}

impl CockpitView {
    /// The Decision row(s) `pane`'s transcript draws after its last row
    /// (`TranscriptPresentation.tail`): every request its selected Subject shows,
    /// as one transcript row each. `key` changes whenever what they draw
    /// does — a request, its sending state, the cursor, a note, a pick, an
    /// error, the head's words.
    pub(crate) fn decision_tail(
        &self,
        pane: &Entity<PaneView>,
        cx: &App,
    ) -> Option<ferrite_pane::transcript::TranscriptTail> {
        let cards = self.decision_cards(pane, cx)?;
        let kept_in = Some(pane.read(cx).geometry.clone());
        Some(card_tail(Cards { kept_in, ..cards }))
    }

    pub(super) fn decision_context(
        &self,
        thread: ThreadKey,
        cx: &App,
    ) -> (Option<Provider>, Option<SharedString>) {
        let Some(open) = self.cockpit.read(cx).thread(thread) else {
            return (None, None);
        };
        let provider = open.provider();
        let context = decision::context_label(
            open.permission_mode()
                .unwrap_or_else(|| self.permission_mode_for(thread.machine(), provider, cx)),
            open.sandbox(),
        );
        (Some(provider), Some(context))
    }

    fn thread_workspace(&self, thread: ThreadKey, cx: &App) -> Option<std::path::PathBuf> {
        self.cockpit
            .read(cx)
            .thread(thread)?
            .workspace()
            .map(|workspace| workspace.cwd().to_path_buf())
    }

    /// One approval's answer (D-4). 1 allows. 2 adopts the provider's
    /// standing answer when it offered one (as `AllowAlways`, or as the
    /// provider's own choice where a plain allow is forbidden), else allows
    /// and keeps a Ferrite thread rule that allows what its pattern covers
    /// from now on. 3 denies — with the note as the message, else the
    /// steer message — and lands the keyboard in the Pane's Composer. A
    /// note after an allow is the Thread's next prompt. False when the
    /// option cannot act.
    pub(super) fn answer_approval_request(
        &mut self,
        thread: ThreadKey,
        request: &PendingDecision,
        choice: ApprovalChoice,
        note: Option<String>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let decision = &request.decision;
        if request.submitting || !matches!(decision.kind, ferrite_core::DecisionKind::Approval) {
            return false;
        }
        let policy = decision.policy;
        let allows = policy.allow && !policy.interaction_required;
        let note = note
            .map(|note| note.trim().to_string())
            .filter(|note| !note.is_empty());
        let mut rule = None;
        let response = match choice {
            ApprovalChoice::Allow if allows => DecisionAnswer::Allow {
                input: decision.input.clone(),
            },
            ApprovalChoice::AllowForThread => match decision::standing_choice(decision) {
                Some((at, _)) if allows => DecisionAnswer::AllowAlways {
                    input: decision.input.clone(),
                    suggestion: decision.suggestions[at].value.clone(),
                },
                Some((at, _)) => DecisionAnswer::Choose {
                    value: decision.suggestions[at].value.clone(),
                },
                None if allows => {
                    let workspace = self.thread_workspace(thread, cx);
                    rule = Some(ThreadRule::new(thread, decision, workspace.as_deref()));
                    DecisionAnswer::Allow {
                        input: decision.input.clone(),
                    }
                }
                None => return false,
            },
            ApprovalChoice::DenyAndSteer if policy.deny => DecisionAnswer::Deny {
                message: note
                    .clone()
                    .unwrap_or_else(|| decision::DENY_AND_STEER.into()),
            },
            _ => return false,
        };
        self.respond_exact(thread, &request.handle, response, cx);
        if let Some(rule) = rule {
            self.decisions.update(cx, |decisions, _| decisions.keep(rule));
        }
        match choice {
            ApprovalChoice::DenyAndSteer => {
                if let Some(window) = window {
                    self.steer(thread, window, cx);
                }
            }
            _ => {
                if let Some(note) = note {
                    let _ = self.cockpit.update(cx, |cockpit, _| cockpit.queue(thread, note));
                }
            }
        }
        cx.notify();
        true
    }

    /// After a denial the operator says what to do instead: the keyboard
    /// lands in that Pane's Composer (Main's, for a child's request).
    fn steer(&mut self, thread: ThreadKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.pane_for(thread) else {
            return;
        };
        if !self.panes[index].read(cx).is_main() {
            self.select_subject(thread, Subject::Main, window, cx);
        }
        self.cockpit.update(cx, |cockpit, _| cockpit.focus_thread(thread));
        self.focus_pane(index, cx);
        let focus = self.panes[index].read(cx).composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Ferrite's thread rules at work: a new approval in a Thread a rule
    /// covers is allowed as it arrives.
    pub(super) fn apply_thread_rules(
        &mut self,
        frame: &[ferrite_client::cockpit::PaneUpdate],
        cx: &mut Context<Self>,
    ) {
        if self.decisions.read(cx).rules().is_empty() {
            return;
        }
        for update in frame {
            let thread = update.thread;
            let rules = self.decisions.read(cx);
            if !rules.covers_any(thread) {
                continue;
            }
            let workspace = self.thread_workspace(thread, cx);
            let covered: Vec<PendingDecision> = self
                .cockpit
                .read(cx)
                .thread(thread)
                .map(|open| {
                    open.pending_decisions()
                        .iter()
                        .filter(|request| {
                            !request.submitting
                                && request.reply_error.is_none()
                                && request.decision.policy.allow
                                && !request.decision.policy.interaction_required
                                && rules.covers(thread, &request.decision, workspace.as_deref())
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            for request in covered {
                self.respond_exact(
                    thread,
                    &request.handle,
                    DecisionAnswer::Allow {
                        input: request.decision.input.clone(),
                    },
                    cx,
                );
            }
        }
    }

    // ------------------------------------------------------------- keys

    /// The `decision::*` actions, on the cockpit's root (the hook every
    /// package registers): the Decisions' view has no element of its own
    /// in the focus chain, so its keys are heard here and handed to it.
    /// The keys are bound where a Decision holds the keyboard on an empty
    /// Composer line; with nothing to answer they fall through to their
    /// other bindings.
    pub(super) fn register_decision_actions<E: InteractiveElement>(
        &self,
        element: E,
        cx: &mut Context<Self>,
    ) -> E {
        element
            .on_action(cx.listener(Self::allow))
            .on_action(cx.listener(Self::deny))
            .on_action(cx.listener(Self::always))
            .on_action(cx.listener(|view, _: &AllowOnce, window, cx| {
                view.answer_chorded(Answer::Allow, window, cx)
            }))
            .on_action(cx.listener(|view, _: &DenyOnce, window, cx| {
                view.answer_chorded(Answer::Deny, window, cx)
            }))
            .on_action(cx.listener(|view, _: &AlwaysAllow, window, cx| {
                view.answer_chorded(Answer::Always, window, cx)
            }))
            .on_action(cx.listener(|view, _: &decision::SelectNext, window, cx| {
                view.decision_key(DecisionKey::Step(1), window, cx)
            }))
            .on_action(cx.listener(|view, _: &decision::SelectPrevious, window, cx| {
                view.decision_key(DecisionKey::Step(-1), window, cx)
            }))
            .on_action(cx.listener(|view, _: &decision::Confirm, window, cx| {
                view.decision_key(DecisionKey::Confirm, window, cx)
            }))
            .on_action(cx.listener(|view, _: &decision::Dismiss, window, cx| {
                view.decision_key(DecisionKey::Dismiss, window, cx)
            }))
            .on_action(cx.listener(|view, _: &decision::Amend, window, cx| {
                view.decision_key(DecisionKey::Amend, window, cx)
            }))
    }

    fn decision_key(&mut self, key: DecisionKey, window: &mut Window, cx: &mut Context<Self>) {
        let taken = self
            .keyed_conversation(window, cx)
            .is_some_and(|pane| self.decision_key_taken(&pane, key, window, cx));
        if !taken {
            cx.propagate();
        }
    }

    /// `key` on the request `pane` shows, answered by the Decisions'
    /// view; false when nothing there takes it.
    pub(super) fn decision_key_taken(
        &mut self,
        pane: &Entity<PaneView>,
        key: DecisionKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self.key_target(pane, None, cx) else {
            return false;
        };
        self.decisions
            .update(cx, |decisions, cx| decisions.key(key, &target, window, cx))
    }

    /// What a Decision key on `pane` acts on: `request`, else the first
    /// request it shows.
    fn key_target(
        &self,
        pane: &Entity<PaneView>,
        request: Option<PendingDecision>,
        cx: &App,
    ) -> Option<KeyTarget> {
        let thread = pane.read(cx).thread()?;
        let request = request.or_else(|| self.shown_request(pane, cx))?;
        let approval = pane::questions_of(&request.decision).is_none()
            && matches!(request.decision.kind, ferrite_core::DecisionKind::Approval);
        let approval_rows = if approval {
            let workspace = self.thread_workspace(thread, cx);
            let provider = self.cockpit.read(cx).thread(thread).map(|open| open.provider());
            decision::approval_rows(&request.decision, provider, workspace.as_deref())
                .iter()
                .map(|row| row.enabled)
                .collect()
        } else {
            Vec::new()
        };
        Some(KeyTarget {
            pane: pane.read(cx).identity,
            thread,
            request,
            approval_rows,
            back: self.note_back(pane, cx),
        })
    }

    /// Whether `handle` still waits on the operator (not answered, not in
    /// flight).
    fn still_waiting(&self, thread: ThreadKey, handle: &DecisionHandle, cx: &App) -> bool {
        self.cockpit.read(cx).thread(thread).is_some_and(|open| {
            open.pending_decisions()
                .iter()
                .any(|request| &request.handle == handle && !request.submitting)
        })
    }

    /// The open note's words, taken (the note closes).
    fn take_decision_note(
        &mut self,
        thread: ThreadKey,
        handle: &DecisionHandle,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let pane = self.conversation(thread, cx)?.read(cx).identity;
        self.decisions
            .update(cx, |decisions, cx| decisions.take_note(pane, handle, cx))
    }

    /// esc on `pane`'s request `handle`: the split button's open menu
    /// closes, else its open note. Whether either was open.
    pub(super) fn close_decision_note(
        &mut self,
        pane: &Entity<PaneView>,
        handle: &DecisionHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let back = self.note_back(pane, cx);
        let pane = pane.read(cx).identity;
        self.decisions
            .update(cx, |decisions, cx| decisions.close_note(pane, handle, &back, window, cx))
    }

    /// ⏎ in the note: the cursor's option goes with the note.
    fn send_decision_note(
        &mut self,
        thread: ThreadKey,
        handle: &DecisionHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.conversation(thread, cx) else {
            return;
        };
        let request = self.cockpit.read(cx).thread(thread).and_then(|open| {
            open.pending_decisions()
                .iter()
                .find(|request| &request.handle == handle)
                .cloned()
        });
        if let Some(target) = request.and_then(|request| self.key_target(&pane, Some(request), cx)) {
            self.decisions.update(cx, |decisions, cx| {
                decisions.key(DecisionKey::Confirm, &target, window, cx)
            });
        }
        window.focus(&self.note_back(&pane, cx), cx);
    }

    /// Where the keyboard goes as `pane`'s note closes: its Composer on
    /// Main, else its transcript.
    fn note_back(&self, pane: &Entity<PaneView>, cx: &App) -> FocusHandle {
        let pane = pane.read(cx);
        if pane.is_main() {
            pane.composer.read(cx).focus_handle(cx)
        } else {
            pane.transcript_focus.clone()
        }
    }

    /// The open note on the focused Pane's Decision, which holds the
    /// keyboard while it is open (the render's focus snap asks).
    pub(super) fn decision_note_focus(&self, cx: &App) -> Option<FocusHandle> {
        let pane = self.panes.get(self.focused(cx))?;
        let request = self.shown_request(pane, cx)?;
        self.decisions
            .read(cx)
            .note_focus(pane.identity, &request.handle, cx)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    Allow,
    Deny,
    Always,
}

impl CockpitView {
    pub(super) fn allow(&mut self, _: &Allow, window: &mut Window, cx: &mut Context<Self>) {
        self.answer_chorded(Answer::Allow, window, cx);
    }

    pub(super) fn deny(&mut self, _: &Deny, window: &mut Window, cx: &mut Context<Self>) {
        self.answer_chorded(Answer::Deny, window, cx);
    }

    pub(super) fn always(&mut self, _: &Always, window: &mut Window, cx: &mut Context<Self>) {
        self.answer_chorded(Answer::Always, window, cx);
    }

    /// ⌘⏎ / ⇧⌘⏎, the approval buttons' chords: they answer whether or not
    /// text is on the line, a Subagent's or a side chat's approval as
    /// Main's.
    pub(super) fn answer_chorded(&mut self, answer: Answer, window: &mut Window, cx: &mut Context<Self>) {
        let keyed = self.keyed_conversation(window, cx);
        if self.side_chat_holds_focus(window, cx) || keyed.as_ref().is_some_and(|pane| !pane.read(cx).is_main()) {
            if let Some(pane) = keyed {
                self.answer_shown(&pane, answer, cx);
            }
        } else {
            self.answer(answer, window, cx);
        }
    }

    /// An approval takes option 1, 3 or 2 through the one answer path; a
    /// question, form or link takes only the deny.
    pub(super) fn answer(&mut self, answer: Answer, window: &mut Window, cx: &mut Context<Self>) {
        // The focused Thread if it is the one waiting; otherwise whichever
        // Thread the wall is flagging. Answering from across the room is the
        // point of the badge.
        let thread = match self.focused_thread(cx) {
            Some(thread)
                if self
                    .cockpit
                    .read(cx)
                    .thread(thread)
                    .and_then(|open| open.pending())
                    .is_some() =>
            {
                Some(thread)
            }
            _ => self.cockpit.read(cx).answer_target(),
        };
        let Some(thread) = thread else {
            return;
        };
        let Some(request) = self.cockpit.read(cx).thread(thread).and_then(|open| {
            let pending = open.pending()?;
            open.pending_decisions()
                .iter()
                .find(|request| {
                    &request.decision == pending
                        && request.subject == Some(ferrite_core::activity::Subject::Main)
                })
                .cloned()
        }) else {
            return;
        };
        if matches!(request.decision.kind, ferrite_core::DecisionKind::Approval) {
            let choice = match answer {
                Answer::Allow => decision::ApprovalChoice::Allow,
                Answer::Always => decision::ApprovalChoice::AllowForThread,
                Answer::Deny => decision::ApprovalChoice::DenyAndSteer,
            };
            // A denial steers from the Pane the operator is in; one sent
            // across the room leaves the keyboard where it is.
            let steer = self.focused_thread(cx) == Some(thread);
            self.answer_approval_request(
                thread,
                &request,
                choice,
                None,
                steer.then_some(window),
                cx,
            );
        } else {
            // A question is answered by its form, never by a bare "allow" —
            // allowing an unanswered question would send the model nothing.
            self.answer_request(thread, request, answer, cx);
        }
        self.facts.acted(self.cockpit.read(cx), thread);
        cx.notify();
    }

    /// Jump to the next Thread waiting on the operator.
    pub(super) fn next_decision(&mut self, _: &NextDecision, window: &mut Window, cx: &mut Context<Self>) {
        let mut requests = Vec::new();
        // The answer order (`Cockpit::needs_you`): ⌘D walks the answer
        // queue top to bottom, so its first press lands on the answer target.
        let queue = self.cockpit.read(cx).needs_you();
        // An owned Thread's come last: the queue leaves them out.
        let owned = self.panes.iter().filter_map(|pane| pane.thread());
        let owned: Vec<_> = owned.filter(|thread| !queue.contains(thread)).collect();
        for thread in queue.into_iter().chain(owned) {
            let side_chat = self.panel.side_chat.read(cx).owns(thread);
            if !side_chat && self.pane_for(thread).is_none() {
                continue;
            }
            let Some(open) = self.cockpit.read(cx).thread(thread) else {
                continue;
            };
            for request in open.pending_decisions() {
                // A side chat shows its subagents' requests with its own.
                let subject = request.subject.clone().filter(|_| !side_chat);
                requests.push((thread, subject.unwrap_or(ferrite_core::activity::Subject::Main)));
            }
        }
        let current = self.keyed_conversation(window, cx).and_then(|pane| {
            let pane = pane.read(cx);
            Some((pane.thread()?, pane.selected.clone()))
        });
        if let Some((thread, subject)) = subagents::next_request(requests, current.as_ref()) {
            if !self.land_on_side_chat(thread, cx) {
                self.select_subject(thread, subject, window, cx);
            }
        }
    }

    /// A live request in the list's words (R7, `request_detail`); its age
    /// from when it was raised.
    pub(super) fn decision_row(
        &self,
        key: ThreadKey,
        notice: &ferrite_core::notifications::DecisionNotice,
        now: std::time::SystemTime,
        cx: &gpui::App,
    ) -> NoticeRow {
        use ferrite_nav::notifications::{Detail, State};
        let open = self.cockpit.read(cx).thread(key);
        let detail = open
            .and_then(|open| {
                open.pending_decisions()
                    .iter()
                    .find(|request| request.handle == notice.id.handle)
                    .map(|request| request.decision.clone())
            })
            .map(|decision| {
                // Codex's patch request names no file; its gated call does.
                let gated_path =
                    || {
                        open?.transcript().blocks().iter().rev().find_map(|block| {
                            match &block.body {
                                ferrite_core::transcript::Body::Tool(call)
                                    if !decision.tool_use_id.is_empty()
                                        && ferrite_pane::transcript::gated(
                                            &call.call,
                                            &decision.tool_use_id,
                                        ) =>
                                {
                                    call.diffs
                                        .first()
                                        .map(|diff| diff.path.clone())
                                        .or_else(|| {
                                            (!call.summary.is_empty()).then(|| call.summary.clone())
                                        })
                                }
                                _ => None,
                            }
                        })
                    };
                let cwd = open
                    .and_then(|open| open.workspace())
                    .map(|binding| binding.cwd());
                ferrite_nav::notifications::request_detail(&decision, notice.kind, cwd, gated_path)
            })
            .unwrap_or(Detail::None);
        NoticeRow {
            target: ferrite_nav::notifications::RowTarget::Decision(notice.id.clone()),
            thread: key,
            title: self.row_title(key, cx),
            state: State::Ask(notice.kind),
            detail,
            when: ferrite_ui::age::since_label(notice.at, now),
            read: notice.read,
            elsewhere: self.machine_label(key.machine(), cx).is_some(),
        }
    }
}

impl CockpitView {
    /// A digit key (`PickOption1..4`, bound where a Decision holds the
    /// keyboard): on an empty line — or wherever no line is being typed —
    /// it picks row `option` of the request this Pane shows (a single
    /// single-select question then answers at once); with text on the line,
    /// a request nobody has read, or nothing to pick, it is a digit again.
    pub(super) fn pick_or_type(
        &mut self,
        option: usize,
        digit: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.keyed_conversation(window, cx) else {
            return;
        };
        let composer = pane.read(cx).composer.clone();
        let typing = pane.read(cx).is_main() && !composer.read(cx).is_empty();
        if !typing && !self.unread(window, cx) && self.decision_key_taken(&pane, DecisionKey::Pick(option), window, cx) {
            return;
        }
        composer.update(cx, |composer, cx| composer.insert(digit, cx));
    }
}

//! An approval's card: what it asks, the command or edit, the note sent
//! with an answer, and its answers.

use super::*;

impl Cards {
    /// An approval (D-1…D-7), the prototype's approval card: the ask as its
    /// title, the command (or the edit's diff), the amend note while it is
    /// open, then `Deny` and `Allow once` with its `⌘` `⏎`. `Allow once`'s
    /// `⌄` opens the menu of every answer (`Allow once`, `Always allow
    /// <pattern>` with what that covers, `Allow and switch to …`, and
    /// `Deny, and tell … what to do instead`). The compact inspector's
    /// narrow column (`narrow`) stacks the answers. ⌘⏎, ⇧⌘⏎, esc, 1–3, ↑↓
    /// and ⏎ still act; the answer ⏎ gives wears the primary face, and its
    /// row's ground in the menu.
    pub(super) fn approval_card(&self, request: PendingDecision, cx: &gpui::App) -> AnyElement {
        let thread = self.thread;
        let handle = request.handle.clone();
        let serial = handle.serial;
        let (eyebrow, title, error) = self.preamble(&request);
        let mut children: Vec<AnyElement> = eyebrow.into_iter().map(IntoElement::into_any_element).collect();
        children.push(title.into_any_element());
        let asked = self
            .asked
            .iter()
            .find(|(id, _)| *id == request.decision.tool_use_id)
            .map(|(_, diff)| diff);
        if let Some(diff) = pane::approval_diff(
            &request.decision,
            asked,
            self.workspace.as_deref(),
            self.reading,
        ) {
            children.push(decision::section(diff).into_any_element());
        } else if let Some(input) = pane::approval_input(
            &request.decision,
            &self.rich,
            format!(
                "approval-input-{}-{}-{}",
                thread.thread().get(),
                handle.generation,
                serial
            )
            .into(),
        ) {
            children.push(
                decision::section(
                    decision::well(pane::shell_command(&request.decision), input)
                        .debug_selector(|| "approval-well".into()),
                )
                .into_any_element(),
            );
        }
        children.extend(error.map(|error| {
            decision::section(decision::error_line("could not send", error)).into_any_element()
        }));
        let rows =
            decision::approval_rows(&request.decision, self.provider, self.workspace.as_deref());
        let enabled = |choice: decision::ApprovalChoice| {
            !request.submitting && rows.iter().any(|row| row.choice == choice && row.enabled)
        };
        let cursor = self
            .forms
            .cursor(&handle)
            .unwrap_or_else(|| decision::first_enabled(&rows));
        let chosen = |choice: decision::ApprovalChoice| {
            choice.index() == cursor && rows.iter().any(|row| row.choice == choice && row.enabled)
        };
        if let Some(note) = self.forms.note(&handle) {
            children.push(self.note_field(&handle, note));
        }
        let answer = |choice: decision::ApprovalChoice| {
            let pick = request.clone();
            self.act(move || DecisionEvent::Approve {
                thread,
                request: pick.clone(),
                choice,
                switch: None,
            })
        };
        let id = |what: &str| SharedString::from(format!("request-{what}-{}-{serial}", thread.thread().get()));
        let stacked = self.narrow;
        let deny = components::text_button(
            id("deny"),
            answer_kind(chosen(decision::ApprovalChoice::DenyAndSteer)),
            "Deny",
            !enabled(decision::ApprovalChoice::DenyAndSteer),
            cx,
        )
        .debug_selector({
            let id = id("deny");
            move || id.to_string()
        })
        .when(stacked, |button| button.w_full())
        .on_click(answer(decision::ApprovalChoice::DenyAndSteer))
        .relative()
        // The deny control has always answered to this name.
        .child(
            div()
                .absolute()
                .inset_0()
                .debug_selector(|| "decision-deny".into()),
        )
        .children(chosen(decision::ApprovalChoice::DenyAndSteer).then(chosen_mark));
        let open = self.forms.menu(&handle);
        let submitting = request.submitting;
        // Where the `⌄` was laid out: a press there is its own, which shuts
        // the menu, not a press outside it.
        let door: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>> = Rc::default();
        let more = {
            let forms = self.forms.clone();
            let toggled = handle.clone();
            let owner = self.owner.clone();
            let door = door.clone();
            let state = if submitting { IconState::Disabled(None) } else { IconState::Plain };
            components::icon_frame(id("more"), IconSize::Inline, "More answers", state, cx, |_| {
                icons::icon(icons::CHEVRON_DOWN, theme::ICON_SM, theme::TEXT).into_any_element()
            })
            .menu_button(
                open,
                |button| button.tip("More answers"),
                move |bounds, _, _| door.set(Some(bounds)),
                move |_, cx| {
                    if !submitting {
                        forms.set_menu(&toggled, !forms.menu(&toggled));
                        refresh(&owner, cx);
                    }
                },
            )
        };
        let allow = decision::allow_button(
            id("allow"),
            if submitting { "Sending\u{2026}" } else { "Allow once" },
            more,
            stacked,
            answer_kind(chosen(decision::ApprovalChoice::Allow)),
            !enabled(decision::ApprovalChoice::Allow),
            cx,
        )
        .debug_selector({
            let id = id("allow");
            move || id.to_string()
        })
        .on_click(answer(decision::ApprovalChoice::Allow))
        .relative()
        .children(chosen(decision::ApprovalChoice::Allow).then(chosen_mark));
        let menu = open.then(|| {
            let mut items: Vec<AnyElement> = Vec::new();
            if enabled(decision::ApprovalChoice::Allow) {
                items.push(
                    decision::allow_menu_row(
                        id("once"),
                        "Allow once",
                        decision::decision_chord("cockpit::CommandEnter"),
                        None,
                        chosen(decision::ApprovalChoice::Allow),
                        shutting(&self.forms, &handle, answer(decision::ApprovalChoice::Allow)),
                    )
                    .debug_selector({
                        let id = id("once");
                        move || id.to_string()
                    })
                    .into_any_element(),
                );
            }
            if enabled(decision::ApprovalChoice::AllowForThread) {
                let (label, note) = decision::always_allow_words(&decision::option_two_pattern(
                    &request.decision,
                    self.workspace.as_deref(),
                ));
                items.push(
                    decision::allow_menu_row(
                        id("always"),
                        label,
                        None,
                        Some(note),
                        chosen(decision::ApprovalChoice::AllowForThread),
                        shutting(&self.forms, &handle, answer(decision::ApprovalChoice::AllowForThread)),
                    )
                    .debug_selector({
                        let id = id("always");
                        move || id.to_string()
                    })
                    .relative()
                    .children(chosen(decision::ApprovalChoice::AllowForThread).then(chosen_mark))
                    .into_any_element(),
                );
            }
            if let Some((mode, label, generation)) = self
                .switch
                .clone()
                .filter(|_| enabled(decision::ApprovalChoice::Allow))
            {
                let pick = request.clone();
                let act = self.act(move || DecisionEvent::Approve {
                    thread,
                    request: pick.clone(),
                    choice: decision::ApprovalChoice::Allow,
                    switch: Some((mode.clone(), generation)),
                });
                items.push(
                    decision::allow_menu_row(
                        id("switch"),
                        format!("Allow and switch to {label}"),
                        None,
                        None,
                        false,
                        shutting(&self.forms, &handle, act),
                    )
                    .debug_selector({
                        let id = id("switch");
                        move || id.to_string()
                    })
                    .into_any_element(),
                );
            }
            if let Some(steer) = rows
                .iter()
                .find(|row| row.choice == decision::ApprovalChoice::DenyAndSteer)
                .filter(|_| enabled(decision::ApprovalChoice::DenyAndSteer))
            {
                items.push(ferrite_ui::menu::rule().into_any_element());
                items.push(
                    decision::allow_menu_row(
                        id("steer"),
                        steer.label.clone(),
                        None,
                        None,
                        chosen(decision::ApprovalChoice::DenyAndSteer),
                        shutting(&self.forms, &handle, answer(decision::ApprovalChoice::DenyAndSteer)),
                    )
                    .debug_selector({
                        let id = id("steer");
                        move || id.to_string()
                    })
                    .into_any_element(),
                );
            }
            // A press outside closes it, as it closes every popup (ADR 0043).
            let forms = self.forms.clone();
            let closing = handle.clone();
            let owner = self.owner.clone();
            decision::allow_menu(items)
                .on_mouse_down_out(move |event, _, cx| {
                    if !door.get().is_some_and(|door| door.contains(&event.position)) {
                        forms.set_menu(&closing, false);
                        refresh(&owner, cx);
                    }
                })
                .into_any_element()
        });
        // The menu hangs from `Allow once`'s left edge, `S3` under it, kept
        // in the window, deferred so it escapes the card's clip.
        let allow = div()
            .relative()
            .flex()
            .flex_shrink_0()
            .when(stacked, |allow| allow.w_full())
            .child(allow)
            .children(menu.map(|menu| {
                deferred(
                    div()
                        .absolute()
                        .top(gpui::relative(1.))
                        .left_0()
                        .mt(px(theme::S3))
                        .child(
                            gpui::anchored()
                                .snap_to_window_with_margin(px(theme::WINDOW_PAD))
                                .child(menu),
                        ),
                )
                .with_priority(ferrite_ui::layer::MENU)
            }));
        let mut actions = decision::footer([deny.into_any_element(), allow.into_any_element()], stacked);
        // Allow and Deny: what must stay in sight at a transcript's foot.
        if let Some(geometry) = self.kept_in.clone() {
            actions = ferrite_ui::components::on_bounds(actions, move |at, _, _| {
                let kept = geometry.get();
                let answers = kept.answers.with_buttons(at);
                geometry.set(crate::pane::PaneGeometry { answers, ..kept });
            });
        }
        children.push(decision::section(actions).into_any_element());
        self.frame(decision::card(serial, children))
            .into_any_element()
    }

    /// The amend note (⇥, D-6): the one-line field under the options. ⏎
    /// sends the cursor's option with it; esc closes it. Inside a child's
    /// `Decision` context the answer keys are bound — in the note they are
    /// letters again.
    pub(super) fn note_field(
        &self,
        handle: &DecisionHandle,
        note: Entity<crate::composer::Composer>,
    ) -> AnyElement {
        let thread = self.thread;
        let (send, confirm, close, dismiss) = (
            handle.clone(),
            handle.clone(),
            handle.clone(),
            handle.clone(),
        );
        let owner = self.owner.clone();
        let enter = handle.clone();
        let mut field = div()
            .w_full()
            .min_w_0()
            // The card's controls keep ↵ for themselves (`native_keys`), so
            // no binding reaches the note: it hears its own ↵.
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let keys = &event.keystroke;
                let plain = !(keys.modifiers.shift
                    || keys.modifiers.control
                    || keys.modifiers.alt
                    || keys.modifiers.platform);
                if keys.key == "enter" && plain {
                    cx.stop_propagation();
                    window.prevent_default();
                    let handle = enter.clone();
                    ask(&owner, DecisionEvent::SendNote { thread, handle }, cx);
                }
            })
            .on_action(self.act::<Submit>(move || DecisionEvent::SendNote {
                thread,
                handle: send.clone(),
            }))
            .on_action(self.act::<decision::Confirm>(move || DecisionEvent::SendNote {
                thread,
                handle: confirm.clone(),
            }))
            .on_action(self.act::<Interrupt>(move || DecisionEvent::CloseNote {
                thread,
                handle: close.clone(),
            }))
            .on_action(self.act::<decision::Dismiss>(move || DecisionEvent::CloseNote {
                thread,
                handle: dismiss.clone(),
            }));
        macro_rules! letter {
            ($action:ty, $text:expr) => {{
                let note = note.clone();
                field = field.on_action(move |_: &$action, _: &mut Window, cx: &mut gpui::App| {
                    note.update(cx, |line, cx| line.insert($text, cx));
                });
            }};
        }
        letter!(PickOption1, "1");
        letter!(PickOption2, "2");
        letter!(PickOption3, "3");
        letter!(PickOption4, "4");
        field.child(decision::note_row(note)).into_any_element()
    }
}

/// The face of an answer's button: the one ⏎ gives stands out.
fn answer_kind(chosen: bool) -> ButtonKind {
    if chosen { ButtonKind::Primary } else { ButtonKind::Plain }
}

/// Names, for the tests, where the card shows the answer ⏎ gives.
fn chosen_mark() -> Div {
    div().absolute().inset_0().debug_selector(|| "decision-chosen".into())
}

/// A menu row's press: the menu shuts, then `act` answers.
fn shutting(
    forms: &RequestForms,
    handle: &DecisionHandle,
    act: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static {
    let (forms, handle) = (forms.clone(), handle.clone());
    move |event, window, cx| {
        forms.set_menu(&handle, false);
        act(event, window, cx);
    }
}

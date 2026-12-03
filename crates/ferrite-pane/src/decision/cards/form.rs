//! An MCP form's card and a link's: the fields it asks for, and the page
//! it opens.

use super::*;

impl Cards {
    /// An MCP form (the prototype never drew one): the card's eyebrow and
    /// title, then a field each — words and numbers in the shared text
    /// field, a yes-or-no and a choice as option rows (`choice::option`,
    /// squared marks where several may be picked) — then Cancel and Send.
    pub(super) fn form_card(
        &self,
        request: PendingDecision,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> AnyElement {
        let thread = self.thread;
        let handle = request.handle.clone();
        let ferrite_core::DecisionKind::Form { fields } = &request.decision.kind else {
            unreachable!("dispatched on the Form kind")
        };
        let fields = fields.clone();
        let (eyebrow, title, error) = self.preamble(&request);
        let forms = self.forms.clone();
        if !forms.0.borrow().contains_key(&handle) {
            let mut form_inputs = HashMap::new();
            for field in &fields {
                let initial = match &field.kind {
                    ferrite_core::FormFieldKind::String { default, .. } => {
                        default.clone().unwrap_or_default()
                    }
                    ferrite_core::FormFieldKind::Number { default, .. } => {
                        default.map(|value| value.to_string()).unwrap_or_default()
                    }
                    ferrite_core::FormFieldKind::Integer { default, .. } => {
                        default.map(|value| value.to_string()).unwrap_or_default()
                    }
                    _ => continue,
                };
                let input = cx.new(|cx| {
                    let mut input = InputState::new(window, cx);
                    input.set_value(initial, window, cx);
                    input
                });
                form_inputs.insert(field.id.clone(), input);
            }
            forms.0.borrow_mut().insert(
                handle.clone(),
                RequestForm {
                    answers: Vec::new(),
                    inputs: Vec::new(),
                    form_inputs,
                    values: form_defaults(&fields),
                    scroll: ScrollHandle::new(),
                },
            );
        }
        let sending = request.submitting;
        let submit_handle = handle.clone();
        let selector = format!("request-submit-{}-{}", thread.thread().get(), handle.serial);
        let mut body = div().w_full().flex().flex_col().gap(px(theme::S5));
        for (field_index, field) in fields.iter().enumerate() {
            let mut section = div()
                .w_full()
                .flex()
                .flex_col()
                .debug_selector({
                    let id = field.id.clone();
                    move || format!("form-field-{id}")
                });
            let typed = matches!(
                field.kind,
                ferrite_core::FormFieldKind::String { .. }
                    | ferrite_core::FormFieldKind::Number { .. }
                    | ferrite_core::FormFieldKind::Integer { .. }
            );
            if typed {
                if let Some(input) = forms.0.borrow()[&handle].form_inputs.get(&field.id) {
                    let id = field.id.clone();
                    section = section.child(
                        ferrite_ui::field::text_field(
                            field.label.clone().into(),
                            div()
                                .debug_selector(move || format!("form-input-{id}"))
                                .child(Input::new(input).appearance(false).disabled(sending)),
                            false,
                            "form-input-focused",
                        ),
                    );
                }
            } else {
                section = section.child(components::section_label(field.label.clone()));
            }
            if !field.description.is_empty() {
                section = section.child(decision::note(field.description.clone()).mt(px(theme::S2)));
            }
            // A pick in the form's values: a press sets it, then the card
            // draws again.
            let set = |value: Box<dyn Fn(Option<&serde_json::Value>) -> serde_json::Value>| {
                let (forms, handle, id, owner) = (forms.clone(), handle.clone(), field.id.clone(), self.owner.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                    if let Some(form) = forms.0.borrow_mut().get_mut(&handle) {
                        let next = value(form.values.get(&id));
                        form.values.insert(id.clone(), next);
                    }
                    refresh(&owner, cx);
                }
            };
            let values = forms.0.borrow()[&handle].values.clone();
            let current = values.get(&field.id);
            match &field.kind {
                ferrite_core::FormFieldKind::Boolean { .. } => {
                    let checked = current.and_then(serde_json::Value::as_bool).unwrap_or(false);
                    section = section.child(
                        option_row(("form-bool", field_index), checked, true, "Enabled", sending, cx)
                            .on_click(set(Box::new(move |_| serde_json::Value::Bool(!checked)))),
                    );
                }
                ferrite_core::FormFieldKind::Enum { options, multi_select, .. } => {
                    for (option_index, option) in options.iter().enumerate() {
                        let value = serde_json::Value::String(option.value.clone());
                        let picked = if *multi_select {
                            current
                                .and_then(serde_json::Value::as_array)
                                .is_some_and(|values| values.contains(&value))
                        } else {
                            current == Some(&value)
                        };
                        let many = *multi_select;
                        section = section.child(
                            option_row(
                                ("form-enum", field_index * 256 + option_index),
                                picked,
                                many,
                                option.label.clone(),
                                sending,
                                cx,
                            )
                            .on_click(set(Box::new(move |held| {
                                if !many {
                                    return value.clone();
                                }
                                let mut values = held
                                    .and_then(serde_json::Value::as_array)
                                    .cloned()
                                    .unwrap_or_default();
                                values.retain(|item| item != &value);
                                if !picked {
                                    values.push(value.clone());
                                }
                                serde_json::Value::Array(values)
                            }))),
                        );
                    }
                }
                _ => {}
            }
            body = body.child(section);
        }
        let cancel_handle = handle.clone();
        let mut children: Vec<AnyElement> = eyebrow.into_iter().map(IntoElement::into_any_element).collect();
        children.push(title.into_any_element());
        let scroll = forms.0.borrow()[&handle].scroll.clone();
        children.push(
            div()
                .id(("form-body", handle.serial as usize))
                .w_full()
                .min_w_0()
                .flex_shrink_1()
                .max_h(px(theme::DECISION_BODY_MAX_H))
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .vertical_scrollbar(&scroll)
                .pr(px(theme::DECISION_SCROLL_GUTTER))
                .child(body)
                .into_any_element(),
        );
        children.extend(error.map(|error| {
            decision::section(
                decision::error_line("not sent", error)
                    .debug_selector(|| "form-validation-error".into()),
            )
            .into_any_element()
        }));
        children.push(
            decision::section(decision::footer(
                [
                    components::text_button(
                        "form-cancel",
                        ButtonKind::Plain,
                        "Cancel",
                        !request.decision.policy.deny || sending,
                        cx,
                    )
                    .debug_selector(|| "form-cancel".into())
                    .on_click(self.act(move || DecisionEvent::Respond {
                        thread,
                        handle: cancel_handle.clone(),
                        answer: DecisionAnswer::Cancel,
                    }))
                    .into_any_element(),
                    components::text_button(
                        "form-send",
                        ButtonKind::Primary,
                        if sending { "Sending\u{2026}" } else { "Send" },
                        !request.decision.policy.allow || sending,
                        cx,
                    )
                    .debug_selector(move || selector.clone())
                    .on_click(self.act(move || DecisionEvent::SendForm {
                        thread,
                        handle: submit_handle.clone(),
                        fields: fields.clone(),
                    }))
                    .into_any_element(),
                ],
                false,
            ))
            .into_any_element(),
        );
        self.frame(decision::card(handle.serial, children), self.overlay)
            .into_any_element()
    }

    /// A request finished outside Ferrite (`External`, the browser link),
    /// or one it cannot answer here (`Unsupported`): the card's eyebrow and
    /// title, what to do in `TEXT_3`, then the answers it allows — `Open
    /// link`, Cancel and `Complete`.
    pub(super) fn link_card(&self, request: PendingDecision, cx: &mut gpui::App) -> AnyElement {
        let thread = self.thread;
        let handle = request.handle.clone();
        let (eyebrow, title, error) = self.preamble(&request);
        let sending = request.submitting;
        let mut children: Vec<AnyElement> = eyebrow.into_iter().map(IntoElement::into_any_element).collect();
        children.push(title.into_any_element());
        let cancel_handle = handle.clone();
        let cancel = components::text_button(
            match &request.decision.kind {
                ferrite_core::DecisionKind::External { .. } => "external-cancel",
                _ => "unsupported-cancel",
            },
            ButtonKind::Plain,
            "Cancel",
            !request.decision.policy.deny || sending,
            cx,
        )
        .on_click(self.act(move || DecisionEvent::Respond {
            thread,
            handle: cancel_handle.clone(),
            answer: DecisionAnswer::Cancel,
        }))
        .into_any_element();
        let actions = match &request.decision.kind {
            ferrite_core::DecisionKind::External { url } => {
                children.push(
                    decision::section(decision::note(
                        "Complete this request in your browser, then confirm here.",
                    ))
                    .into_any_element(),
                );
                let url = url.clone();
                let complete_handle = handle.clone();
                vec![
                    components::text_button(
                        "external-open",
                        ButtonKind::Plain,
                        "Open link",
                        !safe_external_url(&url),
                        cx,
                    )
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .into_any_element(),
                    cancel,
                    components::text_button(
                        "external-complete",
                        ButtonKind::Primary,
                        if sending { "Sending\u{2026}" } else { "Complete" },
                        !request.decision.policy.allow || sending,
                        cx,
                    )
                    .on_click(self.act(move || DecisionEvent::Respond {
                        thread,
                        handle: complete_handle.clone(),
                        answer: DecisionAnswer::Allow {
                            input: serde_json::Value::Null,
                        },
                    }))
                    .into_any_element(),
                ]
            }
            ferrite_core::DecisionKind::Unsupported { reason } => {
                children.push(decision::section(decision::note(reason.clone())).into_any_element());
                vec![cancel]
            }
            _ => vec![cancel],
        };
        children.extend(error.map(|error| {
            decision::section(decision::error_line("could not send", error)).into_any_element()
        }));
        children.push(decision::section(decision::footer(actions, false)).into_any_element());
        self.frame(decision::card(handle.serial, children), self.overlay)
            .into_any_element()
    }
}

/// A form's option: `choice::option` with its mark (squared where several
/// may be picked) and its words.
fn option_row(
    id: impl Into<gpui::ElementId>,
    picked: bool,
    many: bool,
    label: impl Into<SharedString>,
    sending: bool,
    cx: &gpui::App,
) -> gpui::component::button::Button {
    let parts = [
        choice::mark(picked, many).into_any_element(),
        div().flex_1().min_w_0().child(label.into()).into_any_element(),
    ];
    choice::option(id, picked, false, parts, cx)
        .disabled(sending)
        .when(sending, |row| row.text_color(rgb(theme::TEXT_3)))
}

fn safe_external_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

fn form_defaults(fields: &[ferrite_core::FormField]) -> serde_json::Map<String, serde_json::Value> {
    fields
        .iter()
        .filter_map(|field| {
            let value = match &field.kind {
                ferrite_core::FormFieldKind::String { default, .. } => {
                    default.clone().map(serde_json::Value::String)
                }
                ferrite_core::FormFieldKind::Number { default, .. } => default
                    .and_then(serde_json::Number::from_f64)
                    .map(serde_json::Value::Number),
                ferrite_core::FormFieldKind::Integer { default, .. } => {
                    default.map(serde_json::Value::from)
                }
                ferrite_core::FormFieldKind::Boolean { default } => default
                    .or(field.required.then_some(false))
                    .map(serde_json::Value::from),
                ferrite_core::FormFieldKind::Enum {
                    options,
                    multi_select,
                    default,
                    ..
                } => {
                    let allowed = |value: &str| options.iter().any(|option| option.value == value);
                    match default {
                        Some(serde_json::Value::String(value))
                            if !multi_select && allowed(value) =>
                        {
                            Some(serde_json::Value::String(value.clone()))
                        }
                        Some(serde_json::Value::Array(values)) if *multi_select => {
                            Some(serde_json::Value::Array(
                                values
                                    .iter()
                                    .filter(|value| value.as_str().is_some_and(allowed))
                                    .cloned()
                                    .collect(),
                            ))
                        }
                        _ => None,
                    }
                }
            }?;
            Some((field.id.clone(), value))
        })
        .collect()
}

//! A question's card: its questions, their options, the words field and
//! the note.

use super::*;

impl Cards {
    /// A question (D-8), the prototype's question card: the question as
    /// its title, an option row each (`choice::option`, its radio, its
    /// label and its description at the right), the row to type an answer
    /// in, then Skip and Send. Several questions each lead their own rows.
    /// The digits, ↑↓ and ⏎ still pick.
    pub(super) fn question_card(
        &self,
        request: PendingDecision,
        questions: Vec<ferrite_core::questions::Question>,
        working: bool,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> AnyElement {
        let thread = self.thread;
        let handle = request.handle.clone();
        let forms = self.forms.clone();
        if !forms.0.borrow().contains_key(&handle) {
            let inputs = questions
                .iter()
                .map(|question| {
                    cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder("Or type your own answer\u{2026}")
                            .masked(question.secret)
                    })
                })
                .collect();
            forms.0.borrow_mut().insert(
                handle.clone(),
                RequestForm {
                    answers: vec![Default::default(); questions.len()],
                    inputs,
                    form_inputs: Default::default(),
                    values: Default::default(),
                    scroll: ScrollHandle::new(),
                },
            );
        }
        let sending = request.submitting;
        let answers = forms.0.borrow()[&handle].answers.clone();
        let scroll = forms.0.borrow()[&handle].scroll.clone();
        // The question the digit keys and the cursor pick in.
        let target = digit_question(&answers, &questions);
        let cursor = target.map(|qi| {
            forms
                .cursor(&handle)
                .unwrap_or(0)
                .min(questions[qi].options.len().saturating_sub(1))
        });
        let single = questions.len() == 1;
        let overlay = self.overlay;
        let mut content = div()
            .id(("question-content", handle.serial as usize))
            .debug_selector(|| "question-scroll-content".into())
            .w_full()
            .min_w_0()
            .flex_shrink_1()
            .flex()
            .flex_col()
            .gap(px(theme::S5));
        if self.overlay {
            content = content
                .max_h(px(if self.short {
                    theme::DECISION_SHORT_BODY_MAX_H
                } else {
                    theme::DECISION_BODY_MAX_H
                }))
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .vertical_scrollbar(&scroll)
                .pr(px(theme::DECISION_SCROLL_GUTTER));
        }
        for (qi, question) in questions.iter().enumerate() {
            let keyed = target == Some(qi);
            let multi = question.multi_select;
            let mut section = div().flex_shrink_0().w_full().min_w_0().flex().flex_col();
            // A lone question is the title itself; several each lead their
            // own rows.
            if !single {
                section = section.child(decision::question_text(question.question.clone()).mb(px(theme::S4)));
            }
            if multi {
                section = section.child(decision::note("choose any"));
            }
            for (oi, option) in question.options.iter().enumerate() {
                let (label, recommended) = decision::split_recommended(&option.label);
                let picked = answers[qi].picks.contains(&oi);
                let pick_forms = forms.clone();
                let pick_handle = handle.clone();
                let owner = self.owner.clone();
                let description = (!option.description.is_empty()).then(|| option.description.clone());
                let words = div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(theme::S3))
                    .child(label.to_string())
                    .when(recommended, |words| {
                        words.child(
                            div()
                                .debug_selector(|| "decision-recommended".into())
                                .flex_shrink_0()
                                .text_color(rgb(theme::TEXT_3))
                                .child("Recommended"),
                        )
                    });
                let parts = [choice::mark(picked, multi).into_any_element(), words.into_any_element()]
                    .into_iter()
                    .chain(description.map(|text| {
                        div()
                            .flex_shrink(1.)
                            .min_w_0()
                            .text_right()
                            .text_color(rgb(theme::TEXT_3))
                            .child(text)
                            .into_any_element()
                    }));
                section = section.child(
                    choice::option(("question-choice", qi * 256 + oi), picked, keyed && cursor == Some(oi), parts, cx)
                        .debug_selector(move || format!("question-choice-{qi}-{oi}"))
                        .disabled(sending)
                        .accessibility_label(SharedString::from(format!(
                            "{label}{}",
                            if picked { ", selected" } else { "" }
                        )))
                        .when(sending, |row| row.text_color(rgb(theme::TEXT_3)))
                        .on_click(move |_, _, cx| {
                            if let Some(form) = pick_forms.0.borrow_mut().get_mut(&pick_handle) {
                                pick_option(&mut form.answers[qi].picks, oi, multi);
                            }
                            pick_forms.set_cursor(&pick_handle, Some(oi));
                            let handle = pick_handle.clone();
                            ask(&owner, DecisionEvent::Picked { thread, handle }, cx);
                        }),
                );
            }
            // The option in hand shows its preview (a layout, a snippet) in
            // the command's block, as plain text: the cursor's option, else
            // the one picked last.
            let previewed = (keyed.then_some(cursor).flatten())
                .or_else(|| answers[qi].picks.last().copied())
                .and_then(|at| question.options.get(at))
                .and_then(|option| option.preview.as_deref())
                .filter(|preview| !preview.trim().is_empty());
            if let Some(preview) = previewed {
                section = section.child(
                    decision::well(false, preview.to_owned())
                        .debug_selector(move || format!("question-preview-{qi}"))
                        .mt(px(theme::S4)),
                );
            }
            if question.allow_other {
                // The own answer is the row the operator types in, under
                // the options; the digit one past them arms it.
                let selector = format!("request-other-{}-{}-{qi}", thread.thread().get(), handle.serial);
                section = section.child(
                    choice::words_row().mt(px(theme::S2)).child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(move || selector.clone())
                            .cursor_text()
                            .child(
                                gpui::Styled::h(
                                    Input::new(&forms.0.borrow()[&handle].inputs[qi])
                                        .appearance(false)
                                        .disabled(sending),
                                    px(theme::LH_LG),
                                )
                                .px(px(0.))
                                .py(px(0.))
                                .font_family(theme::FONT_UI)
                                .text_size(px(theme::T_MD))
                                .text_color(rgb(theme::TEXT)),
                            ),
                    ),
                );
            }
            content = content.child(section);
        }
        // A plain wait says nothing the card does not: only what adds
        // something stands over it.
        let eyebrow = decision::head_detail([
            if working && !sending { "work continues" } else { "" },
            if !working && !sending && !request.decision.blocks_execution() {
                "answer when ready"
            } else {
                ""
            },
            if request.subject.is_none() { "agent unknown" } else { "" },
        ]);
        let title = if single {
            questions[0].question.clone()
        } else {
            format!("{} questions", questions.len())
        };
        let mut children: Vec<AnyElement> = eyebrow
            .map(|words| decision::eyebrow(words).into_any_element())
            .into_iter()
            .collect();
        children.push(decision::title(title).into_any_element());
        children.push(
            decision::section(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_h_0()
                    .overflow_hidden()
                    .debug_selector(|| "question-viewport".into())
                    .child(content),
            )
            .into_any_element(),
        );
        if let Some(error) = request.reply_error.as_ref().or_else(|| {
            self.request_error
                .as_ref()
                .filter(|(failed, _)| failed == &handle)
                .map(|(_, error)| error)
        }) {
            children.push(decision::section(decision::error_line("not sent", error.clone())).into_any_element());
        }
        if let Some(note) = self.forms.note(&handle) {
            children.push(self.note_field(&handle, note));
        }
        let skip_handle = handle.clone();
        let submit_handle = handle.clone();
        let selector = format!("request-submit-{}-{}", thread.thread().get(), handle.serial);
        children.push(
            decision::section(decision::footer(
                [
                    components::text_button("question-skip", ButtonKind::Plain, "Skip", sending, cx)
                        .on_click(self.act(move || DecisionEvent::Respond {
                            thread,
                            handle: skip_handle.clone(),
                            answer: DecisionAnswer::Deny {
                                message: decision::QUESTION_SKIPPED.into(),
                            },
                        }))
                        .into_any_element(),
                    components::text_button(
                        "question-send",
                        ButtonKind::Primary,
                        if sending { "Sending\u{2026}" } else { "Send" },
                        sending,
                        cx,
                    )
                    .debug_selector(move || selector.clone())
                    .on_click(self.act(move || DecisionEvent::SendQuestions {
                        thread,
                        handle: submit_handle.clone(),
                    }))
                    .into_any_element(),
                ],
                false,
            ))
            .into_any_element(),
        );
        self.frame(decision::card(handle.serial, children), overlay)
            .into_any_element()
    }
}

//! The Decision box: one transcript row with three options, its keys, the
//! amend note, Ferrite's thread rules and the one answer path every
//! surface shares.
#[allow(unused_imports)]
use super::*;

fn answered(fake: &Fake) -> Vec<(String, DecisionAnswer)> {
    fake.answered.borrow().clone()
}

/// A Claude `Bash` approval of `command`.
pub(super) fn bash(id: &str, command: &str) -> Decision {
    Decision {
        delivery: Default::default(),
        kind: Default::default(),
        policy: Default::default(),
        id: id.into(),
        tool_use_id: format!("toolu-{id}"),
        tool_name: "Bash".into(),
        description: String::new(),
        input: serde_json::json!({ "command": command }),
        suggestions: vec![],
    }
}

fn ask(decision: Decision) -> SessionEvent {
    SessionEvent::DecisionRequested { decision }
}

/// One Thread on the board with `decision` waiting on it, the production
/// keys bound.
fn waiting<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
    decision: Decision,
) -> (
    gpui::Entity<CockpitView>,
    Fake,
    &'a mut gpui::VisualTestContext,
) {
    let (core, fake) = cockpit(name, 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    fake.streams.borrow()[0].send(ask(decision)).unwrap();
    tick(cx);
    (view, fake, cx)
}

fn cursor(view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<usize> {
    view.read_with(cx, |view, cx| {
        let request = view.shown_request(&view.panes[0], cx).expect("a Decision waits");
        view.decisions
            .read(cx)
            .forms(view.panes[0].identity)?
            .cursor(&request.handle)
    })
}

fn near(a: gpui::Pixels, b: gpui::Pixels) -> bool {
    (a - b).abs() <= px(0.5)
}

/// D-1, D-3 (the prototype's `.ask`): the ask as the card's title, `S5`
/// in from its edge; the command's block `S4` under it on the same edge;
/// then `Deny` and `Allow once`, its `⌄` inside it, at the card's right,
/// the card's last row.
#[gpui::test]
fn the_decision_box_reads_head_well_options_hint(cx: &mut TestAppContext) {
    let (view, _fake, cx) = waiting(
        "parity-row",
        cx,
        bash("row", "gh issue close 212 --reason \"not planned\""),
    );
    let (thread, serial) = view.read_with(cx, |view, cx| {
        let request = view.shown_request(&view.panes[0], cx).unwrap();
        (view.panes[0].thread().unwrap(), request.handle.serial)
    });
    let card = cx.debug_bounds("question-island").expect("the box");
    assert!(cx.debug_bounds("decision-eyebrow").is_none(), "an owned ask needs no eyebrow");
    let head = cx.debug_bounds("decision-head").expect("the head");
    let well = cx.debug_bounds("approval-well").expect("the command well");
    let allow = bounds(cx, format!("request-allow-{}-{serial}", thread.thread().get()));
    let more = bounds(cx, format!("request-more-{}-{serial}", thread.thread().get()));
    let deny = bounds(cx, format!("request-deny-{}-{serial}", thread.thread().get()));
    let gap = px(ferrite_ui::theme::S4);
    let pad = px(ferrite_ui::theme::S5);
    assert!(near(head.top() - card.top(), pad), "{card:?} / {head:?}");
    assert!(near(head.left() - card.left(), pad), "{card:?} / {head:?}");
    assert!(near(well.left() - card.left(), pad), "{well:?} / {card:?}");
    assert!(near(card.right() - well.right(), pad), "{well:?} / {card:?}");
    assert!(near(well.top() - head.bottom(), gap), "{head:?} / {well:?}");
    // One row: Deny, then Allow once with its `⌄` inside, ending at the
    // card's inner edge.
    assert!(deny.right() <= allow.left());
    assert!(more.left() >= allow.left() && more.right() <= allow.right(), "{more:?} / {allow:?}");
    assert!(near(allow.right(), well.right()), "{allow:?} / {well:?}");
    assert!(near(deny.top(), allow.top()));
    assert!(near(deny.top() - well.bottom(), gap), "{deny:?} / {well:?}");
    assert!(near(card.bottom() - allow.bottom(), pad), "{allow:?} / {card:?}");
    assert!(
        cx.debug_bounds("decision-hints").is_none(),
        "the keys are on the buttons"
    );
    // `Always allow <pattern>` waits in the split button's menu; no body
    // line explains it.
    assert!(cx
        .debug_bounds(format!("request-always-{}-{serial}", thread.thread().get()).leak())
        .is_none());
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    let always = bounds(cx, format!("request-always-{}-{serial}", thread.thread().get()));
    assert!(
        always.top() >= allow.bottom(),
        "the menu hangs under the button"
    );
}

/// D-2: the head's words — the tool as the transcript names it, the
/// provider, its context.
#[gpui::test]
fn the_head_names_its_provider_and_context(cx: &mut TestAppContext) {
    let (view, _fake, cx) = waiting("parity-head", cx, bash("head", "ls"));
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let (provider, context) = view.read_with(cx, |view, cx| view.decision_context(thread, cx));
    assert_eq!(provider, Some(Provider::Claude));
    assert_eq!(
        context.as_deref(),
        Some("default"),
        "Claude's permission mode"
    );
}

/// PS-01: the head states the sandbox the provider announced for this
/// Thread. A later change to the default sandbox is for the next Session
/// and leaves this card as it was; a Session that announced none shows no
/// invented sandbox.
#[gpui::test]
fn the_head_states_the_announced_sandbox_not_the_default(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("parity-sandbox", cx, bash("sandbox", "ls"));
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let context = |view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.decision_context(thread, cx).1)
    };
    assert_eq!(context(&view, cx).as_deref(), Some("default"));
    *fake.sandbox.borrow_mut() = Some("workspace-write".into());
    // A provider says its sandbox in a line it reads, which rings.
    ferrite_core::doorbell::ring();
    tick(cx);
    assert_eq!(
        context(&view, cx).as_deref(),
        Some("workspace-write sandbox")
    );
    view.update(cx, |view, cx| {
        view.change_defaults(
            |defaults| defaults.codex_sandbox = Some("read-only".into()),
            cx,
        )
    });
    tick(cx);
    assert_eq!(
        context(&view, cx).as_deref(),
        Some("workspace-write sandbox"),
        "the default is for the next Session"
    );
}

/// D-4, D-5: `2` with a standing answer offered sends it.
#[gpui::test]
fn option_two_sends_the_providers_standing_answer(cx: &mut TestAppContext) {
    let mut decision = bash("standing", "gh issue close 212");
    decision.suggestions = vec![ferrite_core::DecisionChoice {
        label: "Always allow gh issue".into(),
        value: serde_json::json!({ "rule": "gh issue" }),
        standing: true,
    }];
    let (_view, fake, cx) = waiting("parity-two-standing", cx, decision);
    cx.dispatch_action(PickOption2);
    tick(cx);
    assert!(
        matches!(answered(&fake).as_slice(),
            [(id, DecisionAnswer::AllowAlways { suggestion, .. })]
                if id == "standing" && *suggestion == serde_json::json!({ "rule": "gh issue" })),
        "{:?}",
        answered(&fake)
    );
}

/// D-4: `2` with no standing answer allows and keeps a Ferrite thread
/// rule, which allows later approvals it covers as they arrive — and only
/// those.
#[gpui::test]
fn option_two_without_a_standing_answer_keeps_a_thread_rule(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("parity-two-rule", cx, bash("first", "gh issue close 212"));
    cx.dispatch_action(PickOption2);
    tick(cx);
    assert!(
        matches!(answered(&fake).as_slice(), [(id, DecisionAnswer::Allow { .. })] if id == "first"),
        "{:?}",
        answered(&fake)
    );
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.decisions.read(cx).rules(),
            [ferrite_pane::decision::ThreadRule {
                thread,
                tool: "Bash".into(),
                pattern: "gh issue *".into(),
            }]
        );
    });
    fake.streams.borrow()[0]
        .send(ask(bash("second", "gh issue list --state open")))
        .unwrap();
    tick(cx);
    assert!(
        matches!(answered(&fake).last(), Some((id, DecisionAnswer::Allow { .. })) if id == "second"),
        "the rule allows what it covers: {:?}",
        answered(&fake)
    );
    fake.streams.borrow()[0]
        .send(ask(bash("third", "gh pr merge 3")))
        .unwrap();
    tick(cx);
    assert_eq!(answered(&fake).len(), 2, "what it does not cover waits");
}

/// A deleted Thread's rules go with it.
#[gpui::test]
fn a_deleted_threads_rules_go_with_it(cx: &mut TestAppContext) {
    let (view, _fake, cx) = waiting("parity-rule-deleted", cx, bash("first", "gh issue close 212"));
    cx.dispatch_action(PickOption2);
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let rules = |view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.decisions.read(cx).rules().len())
    };
    assert_eq!(rules(&view, cx), 1, "a rule was made");
    press_nav_verb(&view, thread, MenuVerb::Delete, cx);
    assert_eq!(rules(&view, cx), 0, "it went with its Thread");
}

/// D-4: `3` denies with the steer message, and the keyboard lands in the
/// Pane's Composer.
#[gpui::test]
fn option_three_denies_and_lands_in_the_composer(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("parity-three", cx, bash("steer", "rm -rf build"));
    cx.dispatch_action(PickOption3);
    tick(cx);
    assert!(
        matches!(answered(&fake).as_slice(),
            [(id, DecisionAnswer::Deny { message })]
                if id == "steer" && message == ferrite_pane::decision::DENY_AND_STEER),
        "{:?}",
        answered(&fake)
    );
    let focused = cx.update(|window, cx| {
        view.read(cx).panes[0]
            .read(cx).composer
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    });
    assert!(focused, "the keyboard lands in the Composer to steer");
}

/// D-5: ↓↓ moves the cursor to the third option, wrapping on; ⏎ answers
/// the option under it.
#[gpui::test]
fn the_cursor_moves_and_confirm_answers_its_option(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("parity-cursor", cx, bash("cursor", "cargo test"));
    assert_eq!(cursor(&view, cx), None, "the first option is pre-selected");
    cx.dispatch_action(ferrite_pane::decision::SelectNext);
    cx.dispatch_action(ferrite_pane::decision::SelectNext);
    tick(cx);
    assert_eq!(cursor(&view, cx), Some(2));
    cx.dispatch_action(ferrite_pane::decision::SelectNext);
    tick(cx);
    assert_eq!(cursor(&view, cx), Some(0), "it wraps");
    cx.dispatch_action(ferrite_pane::decision::SelectPrevious);
    cx.dispatch_action(ferrite_pane::decision::Confirm);
    tick(cx);
    assert!(
        matches!(answered(&fake).as_slice(), [(id, DecisionAnswer::Deny { .. })] if id == "cursor"),
        "{:?}",
        answered(&fake)
    );
}

/// Where the card shows the answer ⏎ gives.
fn chosen(cx: &mut gpui::VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds("decision-chosen").expect("the card shows its choice")
}

/// The card shows the answer ⏎ gives, wherever the arrows take it: a
/// button, or the row of the menu that alone holds the lasting answer.
#[gpui::test]
fn the_arrows_show_the_answer_enter_gives(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("chosen-shown", cx, bash("chosen", "git push origin main"));
    let id = view.read_with(cx, |view, cx| {
        let request = view.shown_request(&view.panes[0], cx).unwrap();
        format!("{}-{}", view.panes[0].thread().unwrap().thread().get(), request.handle.serial)
    });
    let allow = bounds(cx, format!("request-allow-{id}"));
    let deny = bounds(cx, format!("request-deny-{id}"));
    assert!(allow.contains(&chosen(cx).center()), "Allow once, before any key");

    cx.simulate_keystrokes("up");
    tick(cx);
    assert!(deny.contains(&chosen(cx).center()), "Deny");
    assert!(cx.debug_bounds("decision-allow-menu").is_none());

    cx.simulate_keystrokes("up");
    tick(cx);
    let always = bounds(cx, format!("request-always-{id}"));
    assert!(always.contains(&chosen(cx).center()), "the lasting answer, in the menu that names it");

    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(matches!(answered(&fake).as_slice(), [(id, DecisionAnswer::Allow { .. })] if id == "chosen"));
    view.read_with(cx, |view, cx| assert_eq!(view.decisions.read(cx).rules().len(), 1, "it was shown, and it lasts"));
}

/// The menu shut, by esc or a press outside, takes the lasting answer with
/// it: ⏎ then allows once, as the card shows, and keeps no rule.
#[gpui::test]
fn a_lasting_answer_out_of_sight_is_never_given(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("chosen-hidden", cx, bash("hidden", "git push origin main"));
    let card = cx.debug_bounds("question-island").unwrap();
    let mut shut_by_press = |cx: &mut gpui::VisualTestContext| {
        cx.simulate_click(card.origin + gpui::point(px(4.), px(4.)), gpui::Modifiers::none())
    };
    let shut_by_escape = |cx: &mut gpui::VisualTestContext| cx.simulate_keystrokes("escape");
    for shut in [&mut shut_by_press as &mut dyn FnMut(&mut gpui::VisualTestContext), &mut { shut_by_escape }] {
        cx.simulate_keystrokes("down");
        tick(cx);
        assert!(cx.debug_bounds("decision-allow-menu").is_some());
        shut(cx);
        tick(cx);
        assert!(cx.debug_bounds("decision-allow-menu").is_none());
    }
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(matches!(answered(&fake).as_slice(), [(id, DecisionAnswer::Allow { .. })] if id == "hidden"));
    view.read_with(cx, |view, cx| assert!(view.decisions.read(cx).rules().is_empty(), "no lasting rule"));
}

/// Where a plain allow is forbidden, the lasting answer is the first that
/// can act: ⏎ shows it, and only the next one gives it.
#[gpui::test]
fn enter_shows_a_lasting_answer_before_it_gives_it(cx: &mut TestAppContext) {
    let mut decision = bash("lasting", "git push origin main");
    decision.policy.interaction_required = true;
    decision.suggestions = vec![ferrite_core::DecisionChoice {
        label: "Allow this session".into(),
        value: serde_json::json!("acceptForSession"),
        standing: true,
    }];
    let (_view, fake, cx) = waiting("chosen-first", cx, decision);
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(answered(&fake).is_empty(), "nothing is granted unseen");
    assert!(cx.debug_bounds("decision-allow-menu").unwrap().contains(&chosen(cx).center()));
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(answered(&fake).len(), 1);
}

/// D-5: esc denies like option 3.
#[gpui::test]
fn dismiss_denies(cx: &mut TestAppContext) {
    let (_view, fake, cx) = waiting("parity-dismiss", cx, bash("dismiss", "make deploy"));
    cx.dispatch_action(ferrite_pane::decision::Dismiss);
    tick(cx);
    assert!(
        matches!(answered(&fake).as_slice(),
            [(id, DecisionAnswer::Deny { message })]
                if id == "dismiss" && message == ferrite_pane::decision::DENY_AND_STEER),
        "{:?}",
        answered(&fake)
    );
}

/// D-6: ⇥ opens the note, which takes the keyboard; ⏎ sends the cursor's
/// option with it — a denial carries it as its message.
#[gpui::test]
fn the_amend_note_rides_a_denial(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("parity-amend-deny", cx, bash("amend", "rm -rf build"));
    cx.dispatch_action(ferrite_pane::decision::SelectPrevious);
    cx.dispatch_action(ferrite_pane::decision::Amend);
    tick(cx);
    assert!(cx.debug_bounds("decision-note").is_some(), "the note opens");
    let focused = view.update_in(cx, |view, window, cx| {
        let request = view.shown_request(&view.panes[0], cx).unwrap();
        view.decisions
            .read(cx)
            .forms(view.panes[0].identity)
            .and_then(|forms| forms.note(&request.handle))
            .expect("a note")
            .focus_handle(cx)
            .is_focused(window)
    });
    assert!(focused, "the note takes the keyboard");
    cx.simulate_input("use cargo clean instead");
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(
        matches!(answered(&fake).as_slice(),
            [(id, DecisionAnswer::Deny { message })]
                if id == "amend" && message == "use cargo clean instead"),
        "{:?}",
        answered(&fake)
    );
}

/// D-6: after an allow the note is the Thread's next prompt, queued on the
/// Session.
#[gpui::test]
fn the_amend_note_follows_an_allow_as_the_next_prompt(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("parity-amend-allow", cx, bash("amend-allow", "cargo test"));
    cx.dispatch_action(ferrite_pane::decision::Amend);
    tick(cx);
    cx.simulate_input("then run clippy");
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(
        matches!(answered(&fake).as_slice(), [(id, DecisionAnswer::Allow { .. })] if id == "amend-allow"),
        "{:?}",
        answered(&fake)
    );
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let queued: Vec<String> = view.read_with(cx, |view, cx| {
        view.cockpit
            .read(cx)
            .thread(thread)
            .unwrap()
            .queue()
            .iter()
            .map(|item| item.text.clone())
            .collect()
    });
    assert_eq!(queued, ["then run clippy"], "the note reached the Session");
}

/// D-6: esc closes the note and the keyboard goes back; a second esc
/// denies.
#[gpui::test]
fn esc_closes_the_note_then_denies(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("parity-amend-esc", cx, bash("amend-esc", "cargo test"));
    cx.dispatch_action(ferrite_pane::decision::Amend);
    tick(cx);
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(cx.debug_bounds("decision-note").is_none(), "esc closed it");
    assert!(
        answered(&fake).is_empty(),
        "closing the note answers nothing"
    );
    let focused = cx.update(|window, cx| {
        view.read(cx).panes[0]
            .read(cx).composer
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    });
    assert!(focused, "the keyboard is back in the Composer");
    cx.dispatch_action(ferrite_pane::decision::Dismiss);
    tick(cx);
    assert!(
        matches!(
            answered(&fake).as_slice(),
            [(_, DecisionAnswer::Deny { .. })]
        ),
        "{:?}",
        answered(&fake)
    );
}

/// esc on the split button's open menu closes it and answers nothing; a
/// second esc denies.
#[gpui::test]
fn esc_closes_the_allow_menu_then_denies(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("parity-menu-esc", cx, bash("menu-esc", "cargo test"));
    let (thread, serial) = view.read_with(cx, |view, cx| {
        let request = view.shown_request(&view.panes[0], cx).unwrap();
        (view.panes[0].thread().unwrap(), request.handle.serial)
    });
    let always = format!("request-always-{}-{serial}", thread.thread().get()).leak();
    let more = bounds(cx, format!("request-more-{}-{serial}", thread.thread().get()));
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds(always).is_some(), "the menu is open");
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(cx.debug_bounds(always).is_none(), "esc closed the menu");
    assert!(answered(&fake).is_empty(), "closing the menu answers nothing");
    assert!(view.read_with(cx, |view, cx| view.shown_request(&view.panes[0], cx).is_some()));
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(
        matches!(
            answered(&fake).as_slice(),
            [(_, DecisionAnswer::Deny { .. })]
        ),
        "{:?}",
        answered(&fake)
    );
}

/// With the note and the menu both open, esc closes the menu first, then
/// the note, and only then denies.
#[gpui::test]
fn esc_closes_the_menu_before_the_note(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("parity-menu-note", cx, bash("menu-note", "cargo test"));
    let (thread, serial) = view.read_with(cx, |view, cx| {
        let request = view.shown_request(&view.panes[0], cx).unwrap();
        (view.panes[0].thread().unwrap(), request.handle.serial)
    });
    let always = format!("request-always-{}-{serial}", thread.thread().get()).leak();
    cx.dispatch_action(ferrite_pane::decision::Amend);
    tick(cx);
    let more = bounds(cx, format!("request-more-{}-{serial}", thread.thread().get()));
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds(always).is_some(), "the menu is open");
    assert!(cx.debug_bounds("decision-note").is_some(), "the note is open");
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(cx.debug_bounds(always).is_none(), "esc closed the menu");
    assert!(cx.debug_bounds("decision-note").is_some(), "the note stays");
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(cx.debug_bounds("decision-note").is_none(), "esc closed the note");
    assert!(answered(&fake).is_empty(), "{:?}", answered(&fake));
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(
        matches!(
            answered(&fake).as_slice(),
            [(_, DecisionAnswer::Deny { .. })]
        ),
        "{:?}",
        answered(&fake)
    );
}

/// D-8: a question's cursor walks its options and ⏎ answers the one under
/// it.
#[gpui::test]
fn a_question_answers_from_its_cursor(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("parity-question-keys", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    fake.streams.borrow()[0].send(question("keys")).unwrap();
    tick(cx);
    assert!(
        cx.debug_bounds("decision-hints").is_none(),
        "the digits are on the rows: no hint footer"
    );
    cx.dispatch_action(ferrite_pane::decision::SelectNext);
    tick(cx);
    assert_eq!(cursor(&view, cx), Some(1));
    cx.dispatch_action(ferrite_pane::decision::Confirm);
    tick(cx);
    assert!(
        matches!(answered(&fake).as_slice(),
            [(id, DecisionAnswer::Questions { answers })] if id == "keys" && answers[0].picks == [1]),
        "{:?}",
        answered(&fake)
    );
}

/// D-8: esc dismisses a question.
#[gpui::test]
fn dismiss_skips_a_question(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("parity-question-dismiss", 1);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    fake.streams.borrow()[0].send(question("skip")).unwrap();
    tick(cx);
    cx.dispatch_action(ferrite_pane::decision::Dismiss);
    tick(cx);
    assert!(
        matches!(answered(&fake).as_slice(),
            [(id, DecisionAnswer::Deny { message })]
                if id == "skip" && message == ferrite_pane::decision::QUESTION_SKIPPED),
        "{:?}",
        answered(&fake)
    );
}

/// The transcript's tail redraws when the Decision does: the cursor moving
/// changes its key, and an answered Decision leaves no tail.
#[gpui::test]
fn the_tail_key_follows_the_cursor(cx: &mut TestAppContext) {
    let (view, _fake, cx) = waiting("parity-tail", cx, bash("tail", "cargo test"));
    let key = |view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.decision_tail(&view.panes[0], cx).map(|tail| tail.key)
        })
    };
    let before = key(&view, cx).expect("a waiting Decision is a tail");
    cx.dispatch_action(ferrite_pane::decision::SelectNext);
    tick(cx);
    let after = key(&view, cx).expect("still waiting");
    assert_ne!(before, after, "the cursor is part of what the tail draws");
    cx.dispatch_action(PickOption1);
    tick(cx);
    assert_eq!(
        key(&view, cx),
        None,
        "an answered Decision leaves the transcript"
    );
}

/// Claude's `Allow and switch to Auto`: the split menu offers the
/// provider's own auto mode (`Settings::auto_mode_for`), named as the
/// Session names it, and only while the Session is not in it already.
#[gpui::test]
fn the_split_offers_the_providers_auto_mode(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("parity-switch-auto", 1);
    *fake.native_controls.borrow_mut() = true;
    *fake.modes.borrow_mut() = Some(
        [
            ("default", "Ask permissions"),
            ("acceptEdits", "Accept edits"),
            ("auto", "Auto"),
        ]
        .map(|(value, label)| ferrite_core::PermissionModeChoice {
            value: value.into(),
            label: label.into(),
        })
        .to_vec(),
    );
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    fake.streams.borrow()[0]
        .send(ask(bash("switch", "ls")))
        .unwrap();
    tick(cx);
    let switch = view.read_with(cx, |view, cx| {
        view.decision_cards(&view.panes[0], cx)
            .and_then(|cards| cards.switch)
            .map(|(mode, label, _)| (mode, label.to_string()))
    });
    assert_eq!(switch, Some(("auto".into(), "Auto".into())));
}

/// A press outside the split button's open menu closes it and answers
/// nothing, as every other menu closes; a press on its `▾` still shuts it.
#[gpui::test]
fn a_press_outside_closes_the_allow_menu(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("parity-menu-outside", cx, bash("menu-outside", "cargo test"));
    let (thread, serial) = view.read_with(cx, |view, cx| {
        let request = view.shown_request(&view.panes[0], cx).unwrap();
        (view.panes[0].thread().unwrap(), request.handle.serial)
    });
    let always = format!("request-always-{}-{serial}", thread.thread().get()).leak();
    let more = bounds(cx, format!("request-more-{}-{serial}", thread.thread().get()));
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds(always).is_some(), "the menu is open");
    let well = cx.debug_bounds("approval-well").expect("the command well");
    cx.simulate_click(well.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds(always).is_none(), "a press outside closed the menu");
    assert!(answered(&fake).is_empty(), "closing the menu answers nothing");
    assert!(view.read_with(cx, |view, cx| view.shown_request(&view.panes[0], cx).is_some()));

    cx.simulate_click(more.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds(always).is_some(), "the menu opens again");
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds(always).is_none(), "a second press on its button shuts it");
    assert!(answered(&fake).is_empty(), "{:?}", answered(&fake));
}

/// Settings coming up closes the allow menu, which draws over a sheet: a
/// press where its row stood reaches Settings and answers nothing.
#[gpui::test]
fn the_allow_menu_goes_as_settings_comes_up(cx: &mut TestAppContext) {
    let (view, fake, cx) = waiting("parity-menu-settings", cx, bash("menu-settings", "cargo test"));
    let (thread, serial) = view.read_with(cx, |view, cx| {
        let request = view.shown_request(&view.panes[0], cx).unwrap();
        (view.panes[0].thread().unwrap(), request.handle.serial)
    });
    let always = format!("request-always-{}-{serial}", thread.thread().get()).leak();
    let more = bounds(cx, format!("request-more-{}-{serial}", thread.thread().get()));
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    tick(cx);
    let row = cx.debug_bounds(always).expect("the menu is open");

    cx.dispatch_action(OpenSettings);
    tick(cx);
    assert!(view.read_with(cx, |view, cx| view.settings_sheet(cx).is_some()), "Settings is up");
    assert!(cx.debug_bounds(always).is_none(), "the menu went with the board");
    cx.simulate_click(row.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(answered(&fake).is_empty(), "{:?}", answered(&fake));
}

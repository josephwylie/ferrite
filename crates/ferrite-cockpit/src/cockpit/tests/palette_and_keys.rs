//! The palette, its keys and commands, the shortcuts sheet, ⇧⇥, ⌘⌫, ⌘I,
//! a request's toast pressed, the effort ladder and the keys an empty
//! Composer line adds.
#[allow(unused_imports)]
use super::*;
use crate::palette::{Act, Section};

/// A Bash approval, as Claude asks for one.
fn bash(id: &str, command: &str) -> SessionEvent {
    SessionEvent::DecisionRequested {
        decision: Decision {
            delivery: Default::default(),
            kind: Default::default(),
            policy: Default::default(),
            id: id.into(),
            tool_use_id: format!("toolu_{id}"),
            tool_name: "Bash".into(),
            description: command.into(),
            input: serde_json::json!({ "command": command }),
            suggestions: vec![],
        },
    }
}

/// The first binding the focused node's context stack resolves `keys` to.
fn resolves(keys: &str, cx: &mut gpui::VisualTestContext) -> Option<&'static str> {
    cx.update(|window, cx| {
        let stack = window.context_stack();
        let keystroke = gpui::Keystroke::parse(keys).unwrap();
        let (bindings, _) = cx
            .key_bindings()
            .borrow()
            .bindings_for_input(&[keystroke], &stack);
        bindings.first().map(|binding| binding.action().name())
    })
}

fn palette_open(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> bool {
    view.read_with(cx, |view, _| view.floats.palette.is_some())
}

/// FL-1: ⌘K opens the palette as the prototype's: 560 wide, centred on
/// the window, its head 14% of the window's height down, over a veil that
/// covers the whole window; its field `BAR_LG`, its rows `ROW` high `S2`
/// in from its sides; esc closes it without interrupting the running turn,
/// and ⌘K toggles it.
#[gpui::test]
fn cmd_k_opens_the_palette_centred_over_the_window(cx: &mut TestAppContext) {
    use ferrite_ui::theme::{BAR_LG, PALETTE_TOP_SHARE, PALETTE_W, ROW, S2};
    let (mut core, fake) = cockpit("palette-open", 1);
    let thread = core.threads()[0];
    let _ = core.send(thread, "keep working".into());
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    assert!(palette_open(&view, cx));
    let palette = cx.debug_bounds("palette").expect("the palette is up");
    assert!((palette.size.width - px(PALETTE_W)).abs() <= px(1.), "560 wide: {palette:?}");
    assert!((palette.center().x - px(720.)).abs() <= px(1.), "centred on the window: {palette:?}");
    assert!(
        (palette.top() - px(900. * PALETTE_TOP_SHARE)).abs() <= px(1.),
        "14vh down: {palette:?}"
    );
    let veil = cx.debug_bounds("palette-veil").expect("the veil");
    assert!(
        veil.left() <= px(0.5)
            && veil.top() <= px(0.5)
            && (veil.size.width - px(1440.)).abs() <= px(1.)
            && (veil.size.height - px(900.)).abs() <= px(1.),
        "the veil covers the window: {veil:?}"
    );
    let input = cx.debug_bounds("palette-input").expect("the field");
    assert!((input.size.height - px(BAR_LG)).abs() < px(0.5), "{input:?}");
    let row = cx.debug_bounds("palette-row-0").expect("a row");
    assert!((row.size.height - px(ROW)).abs() < px(0.5), "{row:?}");
    assert!(
        (row.left() - (palette.left() + px(S2))).abs() < px(0.5)
            && (row.top() - (input.bottom() + px(S2))).abs() < px(0.5),
        "S2 in from the dialog, under the field: {row:?} / {palette:?}"
    );
    assert!(cx.debug_bounds("palette-section-0").is_none(), "no headings at rest");
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(!palette_open(&view, cx), "esc closes the palette");
    assert_eq!(*fake.interrupts.borrow(), 0, "and interrupts nothing");
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    assert!(palette_open(&view, cx));
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    assert!(!palette_open(&view, cx), "⌘K toggles");
    // A press on the veil closes it too.
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    let veil = cx.debug_bounds("palette-veil").unwrap();
    cx.simulate_click(
        gpui::point(veil.left() + px(8.), veil.bottom() - px(8.)),
        gpui::Modifiers::none(),
    );
    tick(cx);
    assert!(!palette_open(&view, cx), "the veil closes the palette");
    assert_eq!(*fake.interrupts.borrow(), 0);
}

/// FL-3 / FL-4: `par` keeps exactly `park thread` and `show parked` among
/// the commands, in the table's order, and the parked Thread among the
/// Threads, its name lit from the start. (`compare with main`, once a
/// third survivor, is `review branch` since ADR 0021.)
#[gpui::test]
#[allow(clippy::single_range_in_vec_init)]
fn par_keeps_two_commands_and_the_parked_thread(cx: &mut TestAppContext) {
    let (mut core, _fake) = cockpit("palette-par", 3);
    let threads = core.threads();
    core.rename_thread(threads[2], "Release notes").now().unwrap();
    // Used today, as a Thread parked within the day is: a log of Ferrite's
    // own marks alone has no known time (`Store::last_activity`).
    let _ = core.send(threads[2], "tidy the release notes".into());
    core.park(threads[2]).now().unwrap();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    cx.simulate_input("par");
    tick(cx);
    view.read_with(cx, |view, cx| {
        let palette = view.floats.palette.as_ref().expect("open").read(cx);
        let survivors = palette.survivors();
        let commands: Vec<&str> = survivors
            .iter()
            .filter(|row| row.section == Section::Commands)
            .map(|row| row.name.as_ref())
            .collect();
        assert_eq!(commands, ["Park thread", "Show parked"]);
        let threads: Vec<&str> = survivors
            .iter()
            .filter(|row| row.section == Section::Threads)
            .map(|row| row.name.as_ref())
            .collect();
        assert_eq!(threads, ["Parked \u{b7} Release notes"]);
        assert_eq!(palette.lit(0), Some(&[0..3][..]), "`Par` lit");
        let park = survivors
            .iter()
            .find(|row| row.name.as_ref() == "Park thread")
            .unwrap();
        assert_eq!(
            park.keys.as_deref(),
            Some(ferrite_ui::keymap::PLATFORM.chord("W").as_str()),
            "existing Park binding"
        );
    });
}

/// FL-2: ↑↓ walk the rows and wrap, and ⇥ steps as ↓ does; ⏎ lands on
/// the cursor's Thread and closes.
#[gpui::test]
fn palette_keys_wrap_and_land_on_a_thread(cx: &mut TestAppContext) {
    let (mut core, _fake) = cockpit("palette-keys", 2);
    let threads = core.threads();
    core.rename_thread(threads[1], "Second thread").now().unwrap();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    view.update(cx, |view, cx| {
        view.focus_pane(0, cx);
        cx.notify();
    });
    tick(cx);
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    let selected = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let palette = view.floats.palette.as_ref().unwrap().read(cx);
            palette.selected().map(|row| row.act.clone())
        })
    };
    let (first, last) = view.read_with(cx, |view, cx| {
        let palette = view.floats.palette.as_ref().unwrap().read(cx);
        let rows = palette.survivors();
        (
            rows.first().map(|row| row.act.clone()),
            rows.last().map(|row| row.act.clone()),
        )
    });
    assert_eq!(selected(cx), first, "the cursor opens on the first row");
    cx.simulate_keystrokes("up");
    tick(cx);
    assert_eq!(selected(cx), last, "↑ wraps to the last");
    cx.simulate_keystrokes("down");
    tick(cx);
    assert_eq!(selected(cx), first, "↓ wraps back");
    cx.simulate_keystrokes("down");
    tick(cx);
    let second = selected(cx);
    cx.simulate_keystrokes("up tab");
    tick(cx);
    assert_eq!(selected(cx), second, "⇥ steps as ↓ does");
    assert!(palette_open(&view, cx), "and keeps the palette open");
    cx.simulate_keystrokes("escape");
    tick(cx);

    // ⏎ on a Thread lands on it.
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    cx.simulate_input("Second");
    tick(cx);
    assert_eq!(selected(cx), Some(Act::Thread(threads[1])));
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(!palette_open(&view, cx));
    assert_eq!(
        view.read_with(cx, |view, cx| view.focused_thread(cx)),
        Some(threads[1])
    );
}

/// Repeated ⌘⌫ clears text without parking the Thread once empty.
#[gpui::test]
fn cmd_backspace_deletes_text_without_parking_empty_threads(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("cmd-backspace", 2);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    let open = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.cockpit.read(cx).threads().len())
    };
    cx.simulate_input("abc def");
    tick(cx);
    cx.simulate_keystrokes("cmd-backspace");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(
            view.panes[view.focused(cx)].read(cx).composer.read(cx).is_empty(),
            "text: delete to start"
        );
    });
    assert_eq!(open(cx), 2, "nothing parked while the line had text");
    cx.simulate_keystrokes("cmd-backspace");
    tick(cx);
    cx.simulate_keystrokes("cmd-backspace");
    tick(cx);
    assert_eq!(open(cx), 2, "repeated deletion must not park empty threads");
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    assert_eq!(open(cx), 1, "cmd-w still parks the focused thread");
}

/// FL-8: `?` on an empty line opens the shortcuts sheet (esc closes it);
/// with text on the line `?` opens nothing.
#[gpui::test]
fn question_mark_opens_the_shortcuts_sheet_on_an_empty_line(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("shortcuts-sheet", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    let open = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, _| view.floats.shortcuts.is_some())
    };
    assert_eq!(resolves("?", cx), Some("shortcuts::Toggle"));
    cx.simulate_keystrokes("?");
    tick(cx);
    assert!(open(cx));
    assert!(cx.debug_bounds("shortcuts-sheet").is_some());
    assert!(
        cx.debug_bounds("palette-veil").is_some(),
        "the palette's veil"
    );
    cx.simulate_keystrokes("down");
    tick(cx);
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(!open(cx));
    assert_eq!(*fake.interrupts.borrow(), 0);
    cx.simulate_input("why");
    tick(cx);
    assert_eq!(resolves("?", cx), None, "a typed `?` is just a character");
}

/// The sheet's filter line holds the keyboard: typing keeps the rows that
/// match (a `?` included, as text), ↑↓ still scroll, ⏎ sends nothing, esc
/// still closes.
#[gpui::test]
fn the_shortcuts_sheet_filters_as_the_operator_types(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("shortcuts-filter", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    cx.simulate_keystrokes("?");
    tick(cx);
    assert!(cx.debug_bounds("shortcuts-input").is_some());
    cx.simulate_input("park");
    tick(cx);
    let labels = |cx: &mut gpui::VisualTestContext| -> Vec<&'static str> {
        view.read_with(cx, |view, cx| {
            let sheet = view.floats.shortcuts.as_ref().expect("open").read(cx);
            sheet.shown(cx).into_iter().map(|row| row.label).collect()
        })
    };
    let shown = labels(cx);
    assert!(shown.contains(&"Park thread"), "{shown:?}");
    assert!(shown.contains(&"Show parked"));
    assert!(!shown.contains(&"New thread"));
    assert_eq!(resolves("down", cx), Some("shortcuts::ScrollDown"));
    // Through key dispatch: no binding claims `?` in the filter, so it is
    // text there.
    assert_eq!(resolves("?", cx), None);
    cx.simulate_keystrokes("?");
    tick(cx);
    assert!(labels(cx).is_empty(), "`?` is typed, not a toggle");
    assert!(view.read_with(cx, |view, _| view.floats.shortcuts.is_some()));
    // ⏎ in the filter sends nothing: not the Pane's draft from under it.
    view.update(cx, |view, cx| {
        let composer = view.panes[view.focused(cx)].read(cx).composer.clone();
        composer.update(cx, |composer, cx| composer.set("draft".into(), cx));
    });
    assert_eq!(resolves("enter", cx), None);
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(fake.sent.borrow().is_empty());
    view.read_with(cx, |view, cx| {
        assert_eq!(view.panes[view.focused(cx)].read(cx).composer.read(cx).text(), "draft");
        assert!(view.floats.shortcuts.is_some());
    });
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(view.read_with(cx, |view, _| view.floats.shortcuts.is_none()));
    assert_eq!(*fake.interrupts.borrow(), 0);
}

/// FL-9: ⇧⇥ steps the Session's permission modes through its own control.
/// With a page, a sheet or a float over the Thread it leaves them alone,
/// and ⏎ and ⌘⏎ leave the line there unsent.
#[gpui::test]
fn shift_tab_and_enter_act_on_a_thread_nothing_covers(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("mode-cycle", 1);
    *fake.native_controls.borrow_mut() = true;
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    assert_eq!(resolves("shift-tab", cx), Some("status::CycleMode"));
    cx.simulate_keystrokes("shift-tab");
    tick(cx);
    assert!(fake
        .controls
        .borrow()
        .contains(&ferrite_core::SessionControl::SetPermissionMode {
            mode: "native-mode".into()
        }));

    fake.controls.borrow_mut().clear();
    cx.simulate_input("not yet");
    let mut reached = Vec::new();
    for over in ["nav-pull-requests", "nav-usage", "cmd-,", "cmd-k", "cmd-/"] {
        if over.starts_with("nav") {
            let button = cx.debug_bounds(over).unwrap();
            cx.simulate_click(button.center(), gpui::Modifiers::none());
        } else {
            cx.simulate_keystrokes(over);
        }
        tick(cx);
        assert!(view.read_with(cx, |view, cx| view.thread_covered(cx)), "{over} covers the Thread");
        cx.simulate_keystrokes("shift-tab");
        tick(cx);
        if !std::mem::take(&mut *fake.controls.borrow_mut()).is_empty() {
            reached.push(over);
        }
        // A pull request's row and the palette's have an ⏎ of their own.
        if ["nav-usage", "cmd-,"].contains(&over) {
            // Off the last control, a select whose menu ⏎ would open.
            cx.simulate_keystrokes("tab cmd-enter enter");
            tick(cx);
        }
        cx.simulate_keystrokes("escape");
        tick(cx);
        assert!(!view.read_with(cx, |view, cx| view.thread_covered(cx)), "{over} is gone");
    }
    assert!(reached.is_empty(), "⇧⇥ changed the mode under {reached:?}");
    assert!(fake.sent.borrow().is_empty(), "{:?}", fake.sent.borrow());
    assert_eq!(composer_text(&view, cx), "not yet");
}

/// FL-16 / FL-17, ADR 0040: the Inbox is the nav's list, requests
/// first; ⌘I hands it the keys on its first card, ↑↓ walk it and stop at
/// its ends, Esc gives the keys back without interrupting; the unread
/// count is the waiting requests only.
#[gpui::test]
fn cmd_i_walks_the_list_requests_first(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("needs-you-list", 6);
    let threads = core.threads();
    for thread in &threads[3..6] {
        let _ = core.send(*thread, "go".into());
    }
    core.focus_thread(threads[0]);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    let stream = |thread: ThreadKey, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.cockpit
                .read(cx)
                .threads()
                .into_iter()
                .position(|open| open == thread)
                .unwrap()
        })
    };
    for (n, thread) in threads[1..3].iter().enumerate() {
        let at = stream(*thread, cx);
        fake.streams.borrow()[at]
            .send(bash(&format!("req{n}"), "gh issue close 212 --reason x"))
            .unwrap();
    }
    for thread in &threads[3..6] {
        let at = stream(*thread, cx);
        fake.streams.borrow()[at]
            .send(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Completed,
                cost_usd: None,
            })
            .unwrap();
    }
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine()).unread_requests(),
            2,
            "2 waiting; 3 unread completions never count"
        );
    });
    cx.simulate_keystrokes("cmd-i");
    tick(cx);
    let column = cx.debug_bounds("nav-column").unwrap();
    let list = cx.debug_bounds("nav-list").expect("the list is up");
    assert!(
        column.contains(&list.origin),
        "in the nav: {list:?} / {column:?}"
    );
    let rows = view.read_with(cx, |view, cx| view.listed_inbox(cx));
    let keys: Vec<ThreadKey> = rows.iter().map(|row| row.thread).collect();
    assert_eq!(rows.len(), 6, "idle open Thread is also in Inbox");
    assert!(rows[0].request() && rows[1].request(), "requests first");
    assert_eq!(
        rows[0].detail.text(),
        "Bash wants to run gh issue close 212"
    );
    let cursor = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.nav_view.read(cx).cursor.as_ref().map(|cursor| cursor.item))
    };
    assert_eq!(cursor(cx), Some(nav::NavItem::Thread(keys[0])));
    cx.simulate_keystrokes("up");
    tick(cx);
    assert_eq!(
        cursor(cx),
        Some(nav::NavItem::Thread(keys[0])),
        "↑ stops at the top"
    );
    cx.simulate_keystrokes("down");
    tick(cx);
    assert_eq!(cursor(cx), Some(nav::NavItem::Thread(keys[1])));
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(!view.read_with(cx, |view, cx| view.nav_view.read(cx).keys_held));
    assert_eq!(cursor(cx), None);
    assert_eq!(*fake.interrupts.borrow(), 0);
}

/// FL-18: a request's toast has no answers of its own. Pressed anywhere,
/// it lands on its Thread with the request showing and leaves; the request
/// is answered there.
#[gpui::test]
fn a_requests_toast_opens_the_request_to_answer_there(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("toast-answers", 2);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    view.update(cx, |view, cx| view.set_nav_collapsed(true, cx));
    tick(cx);
    let (off, at) = view.read_with(cx, |view, cx| {
        let threads = view.cockpit.read(cx).threads();
        let at = threads
            .iter()
            .position(|thread| Some(*thread) != view.focused_thread(cx))
            .unwrap();
        (threads[at], at)
    });
    fake.streams.borrow()[at]
        .send(bash("one", "gh issue close 212 --reason x"))
        .unwrap();
    tick(cx);
    ring(cx);
    let toast = bounds(cx, format!("toast-{}", off.thread().get()));
    cx.simulate_click(toast.center(), gpui::Modifiers::none());
    tick(cx);
    let serial = view.read_with(cx, |view, cx| {
        assert_eq!(view.focused_thread(cx), Some(off), "it landed on the request's Thread");
        assert!(view.toasts.read(cx).inbox().toasts().is_empty(), "the toast went");
        view.shown_request(&view.panes[view.focused(cx)], cx).expect("the request shows").handle.serial
    });
    let allow = bounds(cx, format!("request-allow-{}-{serial}", off.thread().get()));
    cx.simulate_click(allow.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(fake
        .answered
        .borrow()
        .iter()
        .any(|(id, answer)| id == "one" && matches!(answer, DecisionAnswer::Allow { .. })));
}

/// FL-19 / FL-12: an empty Composer line under a Decision resolves the
/// Decision keys (↑↓ ⏎ esc ⇥), the number keys and `?`; with text on the
/// line every key edits it, and a typed number is a character.
#[gpui::test]
fn decision_keys_resolve_only_on_an_empty_line(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("decision-keys", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    fake.streams.borrow()[0].send(decision("keys")).unwrap();
    tick(cx);
    for (keys, action) in [
        ("up", "decision::SelectPrevious"),
        ("down", "decision::SelectNext"),
        ("enter", "decision::Confirm"),
        ("escape", "decision::Dismiss"),
        ("tab", "decision::Amend"),
        ("1", "cockpit::PickOption1"),
        ("3", "cockpit::PickOption3"),
        ("cmd-backspace", "composer::DeleteToStart"),
    ] {
        assert_eq!(resolves(keys, cx), Some(action), "{keys} on an empty line");
    }
    cx.simulate_input("go");
    tick(cx);
    assert_eq!(
        resolves("enter", cx),
        Some("cockpit::Submit"),
        "text: ⏎ sends"
    );
    assert_eq!(
        resolves("cmd-backspace", cx),
        Some("composer::DeleteToStart"),
        "text: ⌘⌫ deletes"
    );
    cx.simulate_keystrokes("1");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.panes[view.focused(cx)].read(cx).composer.read(cx).text(),
            "go1",
            "a typed number is a character"
        );
    });
}

/// FL-13: every model with a ladder shows exactly one inverse step — the
/// effort in force, else the CLI's own.
#[gpui::test]
fn the_effort_ladder_always_has_a_chosen_step(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("effort-ladder", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    for model in ferrite_core::models::fallback(Provider::Claude) {
        view.update(cx, |view, cx| {
            let _ = view.cockpit.update(cx, |cockpit, _| cockpit.set_model(
                thread,
                Some(model.value.clone()).filter(|value| value != "default"),
            ).now());
        });
        tick(cx);
        let ladder = view.read_with(cx, |view, cx| view.effort_ladder(thread, cx));
        match ladder {
            Some((steps, labels, chosen)) => {
                assert_eq!(steps.len(), labels.len());
                assert!(chosen.is_some(), "{} shows its level", model.value);
            }
            None => assert!(model.efforts.is_empty(), "{} has no ladder", model.value),
        }
    }
}

/// Three Threads in one registered Project, the first focused: the third
/// waits on a Bash approval, the second finished out of sight.
fn palette_states<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (
    Entity<CockpitView>,
    ProjectKey,
    Vec<ThreadKey>,
    &'a mut gpui::VisualTestContext,
) {
    let (mut core, fake) = cockpit(name, 0);
    let project = core.register_project(core.first_machine(), &here()).now().unwrap();
    for _ in 0..3 {
        core.open(core.first_machine(), Provider::Claude, WorkspaceChoice::Main { checkout: here() })
            .unwrap();
    }
    let mut threads = core.threads();
    threads.sort();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    view.update(cx, |view, cx| view.focus_thread(threads[0], cx));
    tick(cx);
    fake.streams.borrow()[1]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    fake.streams.borrow()[2]
        .send(bash("perm_3", "cargo test"))
        .unwrap();
    tick(cx);
    (view, project, threads, cx)
}

/// The Threads the open palette shows, in order.
fn palette_threads(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Vec<ThreadKey> {
    view.read_with(cx, |view, cx| {
        let palette = view.floats.palette.as_ref().unwrap().read(cx);
        palette
            .survivors()
            .iter()
            .filter_map(|row| match row.act {
                Act::Thread(thread) => Some(thread),
                _ => None,
            })
            .collect()
    })
}

/// ⌘K's status filters: a line of one letter — `b` `w` `i` `d` — keeps
/// one of the four states' Threads and says which at the input's right,
/// `a` keeps every state, and commands stay throughout. Every key types:
/// the next letter makes the line a search, the filter gone.
#[gpui::test]
fn a_one_letter_palette_line_filters_by_status(cx: &mut TestAppContext) {
    let (view, _project, threads, cx) = palette_states("palette-filters", cx);
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    // At rest ⌘K lists only the Threads used last.
    let recents = palette_threads(&view, cx);
    assert_eq!(recents.len(), crate::palette::RECENTS_MAX);
    assert!(recents.iter().all(|thread| threads.contains(thread)));
    for (key, kept) in [
        ("b", vec![threads[2]]),
        ("d", vec![threads[1]]),
        ("i", vec![threads[0]]),
        ("w", vec![]),
    ] {
        cx.simulate_keystrokes(key);
        tick(cx);
        assert_eq!(palette_threads(&view, cx), kept, "{key}");
        assert!(cx.debug_bounds("palette-filter").is_some(), "{key} says so");
        view.read_with(cx, |view, cx| {
            let palette = view.floats.palette.as_ref().unwrap().read(cx);
            assert_eq!(palette.query(cx), key, "{key} types");
            assert!(
                palette
                    .survivors()
                    .iter()
                    .any(|row| row.section == Section::Commands),
                "{key}: commands have no state and stay"
            );
        });
        cx.simulate_keystrokes("backspace");
        tick(cx);
    }
    cx.simulate_keystrokes("a");
    tick(cx);
    assert_eq!(palette_threads(&view, cx), threads, "a: every state");
    assert!(cx.debug_bounds("palette-filter").is_none());
    cx.simulate_keystrokes("backspace d e");
    tick(cx);
    assert!(cx.debug_bounds("palette-filter").is_none(), "a search");
    view.read_with(cx, |view, cx| {
        let palette = view.floats.palette.as_ref().unwrap().read(cx);
        assert_eq!(palette.query(cx), "de", "no key is lost to a filter");
    });
}

/// ⌘K jumps to a Project — its Thread that most needs the operator — and
/// the cursor's Thread names its working directory in its tooltip.
#[gpui::test]
fn the_palette_jumps_to_a_project_and_names_a_threads_directory(cx: &mut TestAppContext) {
    let (view, project, threads, cx) = palette_states("palette-jumps", cx);
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    // At rest the cursor is on a recent Thread: its tooltip names its cwd.
    let detail = view.read_with(cx, |view, cx| {
        let palette = view.floats.palette.as_ref().unwrap().read(cx);
        palette.selected().and_then(|row| row.detail.clone())
    });
    // Projects wait for a query (⌘K rests on the recent Threads).
    view.update(cx, |view, cx| {
        let title = view
            .every_project(cx)
            .into_iter()
            .find(|(key, _, _)| *key == project)
            .map(|(_, _, title)| title)
            .expect("the Project");
        let palette = view.floats.palette.clone().expect("open");
        let line = palette.read(cx).input.clone();
        line.update(cx, |line, cx| line.set(title, cx));
    });
    tick(cx);
    let row = view.read_with(cx, |view, cx| {
        let palette = view.floats.palette.as_ref().unwrap().read(cx);
        palette
            .survivors()
            .into_iter()
            .find(|row| row.act == Act::Project(project))
            .cloned()
            .expect("a row per Project with an open Thread")
    });
    assert_eq!(row.section, Section::Projects);
    assert_eq!(
        row.status,
        Some(nav::ThreadState::Waiting(nav::Ask::Approval)),
        "its roll-up"
    );
    assert_eq!(row.context.as_ref(), "3 threads");
    let shown = home_relative(&here());
    assert_eq!(detail.as_deref(), Some(shown.as_str()), "the cursor's cwd");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.run_palette_act(row.act, window, cx)
        })
    });
    tick(cx);
    assert_eq!(
        view.read_with(cx, |view, cx| view.cockpit.read(cx).roster().focused_thread()),
        Some(threads[2]),
        "the Project's Thread that waits"
    );
}

/// The owner's ⌘K bug: open the palette, wait (1.5s, its entrance long
/// done), esc. The first esc closes it — off the screen, not just out of
/// the state — with no further input to draw the frame that clears it,
/// and a click then reaches the board under it. As in the app: the
/// motion kit live, the keyboard in a Composer (its caret blinking over a
/// cached Cockpit), frames only when asked for.
#[gpui::test]
fn esc_after_a_wait_closes_the_palette_on_screen(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (core, fake) = cockpit("palette-esc-after-wait", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    view.update(cx, |view, cx| {
        view.focus_pane(0, cx);
        cx.notify();
    });
    tick(cx);
    display_frames(cx, 1000);
    cx.simulate_keystrokes("cmd-k");
    display_frames(cx, 1500);
    assert!(cx.debug_bounds("palette").is_some(), "the palette is up");

    cx.simulate_keystrokes("escape");
    display_frames(cx, 1000);
    assert!(!palette_open(&view, cx), "the first esc closes the palette");
    assert!(
        cx.debug_bounds("palette").is_none(),
        "and its exit finishes on screen without another input"
    );
    assert_eq!(*fake.interrupts.borrow(), 0, "esc interrupted nothing");
}

/// Let `ms` pass a display frame at a time, drawing each frame asked for.
fn display_frames(cx: &mut gpui::VisualTestContext, ms: u64) {
    for _ in 0..ms / 16 {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
}

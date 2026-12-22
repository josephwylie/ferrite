use super::*;

/// What the focused Thread's details card says of its context once its menu
/// shows it: the count, and the window where one is named.
pub(super) fn details_context(
    view: &Entity<CockpitView>,
    cx: &mut gpui::VisualTestContext,
) -> Option<(u64, Option<u64>)> {
    view.update(cx, |view, cx| {
        let context = ferrite_core::settings::ContextCardItem::Context;
        view.change_settings(|settings| settings.context_card_preferences.set(context, true), cx);
        let thread = view.focused_thread(cx).unwrap();
        let card = view.details_content(thread, &ferrite_core::activity::Subject::Main, 0, cx);
        card.context.map(|context| (context.tokens, context.window))
    })
}

/// The details card asks for a fresh context reading as it opens; the
/// Overview, which shows none, does not.
#[gpui::test]
fn contract_context_reading_refreshes_once_on_open(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("native-context-ui", 1);
    *fake.native_controls.borrow_mut() = true;
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(800.)));
    for event in [
        SessionEvent::TokenUsage {
            total_tokens: 12000,
            input_tokens: 10000,
            cached_input_tokens: 1000,
            output_tokens: 2000,
            reasoning_output_tokens: 500,
            context_window: Some(180000),
        },
        SessionEvent::ContextDetails {
            details: ferrite_core::ContextDetails {
                is_auto_compact_enabled: Some(true),
                categories: vec![
                    ferrite_core::ContextCategory {
                        name: "Messages".into(),
                        tokens: 12000,
                    },
                    ferrite_core::ContextCategory {
                        name: "MCP tools (deferred)".into(),
                        tokens: 9000,
                    },
                ],
                mcp_tools: vec![ferrite_core::ContextItem {
                    name: "mcp__docs__search".into(),
                    tokens: 202,
                }],
                ..Default::default()
            },
        },
    ] {
        fake.streams.borrow()[0].send(event).unwrap();
    }
    tick(cx);
    let thread = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads()[0]);
    view.update(cx, |view, cx| view.open_panel(thread, cx));
    cx.run_until_parked();
    assert!(fake.controls.borrow().is_empty(), "the Overview shows no context");
    view.update_in(cx, |view, window, cx| view.toggle_details_now(window, cx));
    cx.run_until_parked();
    assert_eq!(
        fake.controls.borrow().as_slice(),
        [ferrite_core::SessionControl::RefreshContext]
    );
    assert_eq!(details_context(&view, cx), Some((12000, Some(180000))));
    cx.run_until_parked();
    assert_eq!(
        fake.controls.borrow().len(),
        1,
        "drawing the open card again must not request another refresh"
    );
}

#[gpui::test]
fn contract_session_controls_use_shared_native_handles(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("native-session-ui", 1);
    bind_production_keys(cx);
    *fake.native_controls.borrow_mut() = true;
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1100.), px(800.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::McpServers {
            servers: vec![ferrite_core::McpServer {
                name: "search".into(),
                status: ferrite_core::McpStatus::NeedsAuth,
                error: Some("Sign in to search".into()),
            }],
        })
        .unwrap();
    fake.streams.borrow()[0]
        .send(SessionEvent::Progress {
            event: ferrite_core::progress::ProgressEvent::BackgroundSnapshot {
                tasks: vec![ferrite_core::progress::BackgroundTask {
                    id: "task:1".into(),
                    label: "Background check".into(),
                    detail: "shell".into(),
                    status: ferrite_core::progress::TaskStatus::Working,
                }],
            },
        })
        .unwrap();
    tick(cx);
    // The session controls are the palette's (FL-4): `refresh MCP` runs the
    // native refresh, `background tasks` opens the card.
    assert!(
        cx.debug_bounds("session-controls-1").is_none(),
        "the status line has no `•••`"
    );
    cx.simulate_keystrokes("cmd-k");
    cx.run_until_parked();
    cx.simulate_input("refresh");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(fake
        .controls
        .borrow()
        .contains(&ferrite_core::SessionControl::RefreshMcp));
    cx.simulate_keystrokes("cmd-k");
    cx.run_until_parked();
    // `background` alone also finds the Thread whose word it is now.
    cx.simulate_input("background tasks");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    tick(cx);
    let reconnect = cx.debug_bounds("mcp-reconnect-0").unwrap();
    cx.simulate_click(reconnect.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(fake
        .controls
        .borrow()
        .contains(&ferrite_core::SessionControl::ReconnectMcp {
            server: "search".into()
        }));
    let stop = cx.debug_bounds("background-stop-0").unwrap();
    cx.simulate_click(stop.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(fake
        .controls
        .borrow()
        .contains(&ferrite_core::SessionControl::StopTask {
            id: "task:1".into()
        }));
    assert!(
        fake.sent.borrow().is_empty(),
        "controls cannot become chat prompts"
    );
    assert!(
        cx.debug_bounds("mcp-status-0-needs-auth").is_some(),
        "native status must remain visible beside the server identity"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("mcp-reconnect-0").is_none(),
        "Escape closes controls rather than interrupting Main"
    );
    assert_eq!(*fake.interrupts.borrow(), 0);
}

#[gpui::test]
fn contract_permission_and_mcp_auth_controls_are_native(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("native-auth-ui", 1);
    bind_production_keys(cx);
    *fake.native_controls.borrow_mut() = true;
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1100.), px(1000.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::McpServers {
            servers: vec![ferrite_core::McpServer {
                name: "search".into(),
                status: ferrite_core::McpStatus::NeedsAuth,
                error: None,
            }],
        })
        .unwrap();
    tick(cx);
    // The card opens from the palette's `background tasks` (FL-4).
    cx.simulate_keystrokes("cmd-k");
    cx.run_until_parked();
    cx.simulate_input("background");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    tick(cx);
    let mode = cx
        .debug_bounds("permission-mode-0")
        .expect("provider-supplied permission mode exposed");
    cx.simulate_click(mode.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(fake
        .controls
        .borrow()
        .contains(&ferrite_core::SessionControl::SetPermissionMode {
            mode: "native-mode".into()
        }));
    let login = cx
        .debug_bounds("mcp-login-0")
        .expect("native sign-in action");
    cx.simulate_click(login.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(fake
        .controls
        .borrow()
        .contains(&ferrite_core::SessionControl::LoginMcp {
            server: "search".into()
        }));
    fake.streams.borrow()[0]
        .send(SessionEvent::McpAuthorization {
            server: "search".into(),
            url: Some("https://example.com/authorize".into()),
        })
        .unwrap();
    tick(cx);
    assert!(
        cx.debug_bounds("mcp-authorize-0").is_some(),
        "authorization link requires an explicit user click"
    );
    let reload = cx.debug_bounds("mcp-reload").unwrap();
    cx.simulate_click(reload.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(fake
        .controls
        .borrow()
        .contains(&ferrite_core::SessionControl::ReloadMcp));
    assert!(fake.sent.borrow().is_empty());
    fake.streams.borrow()[0]
        .send(SessionEvent::McpAuthorization {
            server: "search".into(),
            url: None,
        })
        .unwrap();
    tick(cx);
    assert!(cx.debug_bounds("mcp-authorize-0").is_none());
}

/// The provider's own reading is what the details card's Context says: its
/// count over its window. The turn's accounting is kept, not drawn.
#[gpui::test]
fn contract_native_context_reads_in_the_details_card(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("native-usage-details-ui", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(1000.)));
    for event in [
        SessionEvent::ContextUsage {
            total_tokens: 12000,
            context_window: Some(180000),
        },
        SessionEvent::UsageDetails {
            details: ferrite_core::UsageDetails {
                scope: ferrite_core::UsageScope::Turn,
                input_tokens: 100,
                cached_input_tokens: 20,
                output_tokens: 30,
                reasoning_output_tokens: 10,
            },
        },
        SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: Some(0.04),
        },
    ] {
        fake.streams.borrow()[0].send(event).unwrap();
    }
    tick(cx);
    cx.run_until_parked();
    assert_eq!(details_context(&view, cx), Some((12000, Some(180000))));
    assert!(cx.debug_bounds("usage-input-100").is_none(), "the turn's accounting is kept, not drawn");
    assert!(
        cx.debug_bounds("usage-cost-0.04").is_none(),
        "the cost is kept, not shown"
    );
}

#[gpui::test]
fn contract_native_turn_diff_is_kept_without_a_fake_tool(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("native-turn-diff-ui", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1100.), px(900.)));
    fake.streams.borrow()[0].send(SessionEvent::TurnDiff{turn_id:"native-turn".into(),diff:"diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old-native\n+new-native\n".into()}).unwrap();
    tick(cx);
    view.read_with(cx, |v, cx| {
        let thread = v.panes[0].thread().unwrap();
        let open = v.cockpit.read(cx).thread(thread).unwrap();
        // The transcript keeps the turn's change set and draws no summary
        // row for it.
        assert_eq!(
            open.transcript()
                .turn_diff()
                .map(|diff| diff.turn_id.as_str()),
            Some("native-turn")
        );
        assert!(
            !open
                .transcript()
                .blocks()
                .iter()
                .any(|b| matches!(b.body, ferrite_core::transcript::Body::Tool(_))),
            "turn diff is not a fabricated tool call"
        );
    });
}

#[gpui::test]
fn the_composer_mode_chip_opens_a_native_mode_menu_while_idle(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("native-mode-chip", 1);
    bind_production_keys(cx);
    *fake.native_controls.borrow_mut() = true;
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1100.), px(800.)));
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    fake.streams.borrow()[0]
        .send(SessionEvent::PermissionMode {
            mode: "native-mode".into(),
        })
        .unwrap();
    tick(cx);
    let chip = debug_bounds(cx, format!("mode-picker-{}", thread.thread().get()))
        .expect("the mode chip rides an idle Pane, not only a streaming one");
    cx.simulate_click(chip.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.mode_menu().is_some(), "a click opens the mode menu");
    });
    tick(cx);
    view.read_with(cx, |view, _| {
        assert!(view.mode_menu().is_some(), "the menu survives a redraw");
    });
    // The menu rests above its chip (SPEC §5.5), clear of it; its one
    // segment is the pick.
    let item = cx
        .debug_bounds("mode-segment-0")
        .expect("the mode menu's segment is drawn");
    assert!(item.bottom() <= chip.top(), "{item:?} over {chip:?}");
    cx.simulate_click(item.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(
        fake.controls
            .borrow()
            .contains(&ferrite_core::SessionControl::SetPermissionMode {
                mode: "native-mode".into()
            }),
        "a pick is the native control: {:?}",
        fake.controls.borrow()
    );
}

/// Background work (HD64, Claude's `bg-tasks-panel.png`): no shelf over
/// the Composer. A call launched into the background runs on past its
/// turn, its row live (the running mark and its clock); the Overview lists
/// it with its Stop in plain sight, and the row opens the Background tasks
/// pane, where its stop square shows under the pointer. Handed back, the row settles, the pane counts
/// it finished and the Overview lets it go.
#[gpui::test]
fn background_work_lives_in_its_row_the_rail_and_the_pane(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-work", 1);
    *fake.native_controls.borrow_mut() = true;
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    let send = |event: SessionEvent| fake.streams.borrow()[0].send(event).unwrap();
    send(SessionEvent::ToolStarted {
        id: "call".into(),
        name: "Bash".into(),
        input: serde_json::json!({"command": "sleep 20 && echo done", "description": "Sleep 20s then print done"}),
    });
    send(SessionEvent::ToolCompleted {
        id: "call".into(),
        output: "Command running in background with ID: b1.".into(),
        is_error: false,
        result: ferrite_core::ToolResult::Background { task: "b1".into() },
    });
    send(SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    });
    tick(cx);
    view.update(cx, |view, cx| {
        let thread = view.focused_thread(cx).unwrap();
        view.open_panel(thread, cx);
    });
    tick(cx);
    assert!(
        cx.debug_bounds("composer-shelf").is_none(),
        "no pill over the Composer"
    );
    assert!(
        cx.debug_bounds("tool-background-live").is_some(),
        "the launching row is live after its turn ended"
    );
    let listed = cx.debug_bounds("panel-background-0").expect("the Overview lists it");
    assert!(cx.debug_bounds("panel-overview-empty").is_none());
    // Its Stop asks the Session, and a refusal is said on the row.
    let stop = cx.debug_bounds("background-stop-call").expect("its Stop, no pointer needed");
    assert!(listed.contains(&stop.center()));
    *fake.fail_control.borrow_mut() = true;
    cx.simulate_click(stop.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("background-row-refused").is_some());
    *fake.fail_control.borrow_mut() = false;
    cx.simulate_click(stop.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("background-row-stopping").is_some());
    let asked = ferrite_core::SessionControl::StopTask { id: "b1".into() };
    assert_eq!(*fake.controls.borrow(), [asked]);
    assert!(cx.debug_bounds("background-pane").is_none(), "the press opened nothing");

    // The row's `View live output ▸` opens the pane; a press on the
    // command's row there opens it on its output.
    let live = cx.debug_bounds("tool-background-live").unwrap();
    cx.simulate_mouse_down(live.center(), gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(live.center(), gpui::MouseButton::Left, gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("background-pane").is_some());
    let row = cx.debug_bounds("background-running-0").unwrap();
    assert!(cx.debug_bounds("background-output").is_none(), "a row, as the prototype's");
    cx.simulate_click(row.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("background-output").is_some());
    tick(cx);
    let stop = cx
        .debug_bounds("background-stop-call")
        .expect("under the pointer the row has a stop square");
    cx.simulate_click(stop.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(fake
        .controls
        .borrow()
        .contains(&ferrite_core::SessionControl::StopTask { id: "b1".into() }));
    assert!(cx.debug_bounds("background-output").is_some(), "the stop leaves it open");
    // A press on the row again closes it.
    cx.simulate_click(row.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("background-output").is_none());

    send(SessionEvent::ToolCompleted {
        id: "call".into(),
        output: "done\n".into(),
        is_error: false,
        result: ferrite_core::ToolResult::Command {
            stdout: "done\n".into(),
            stderr: String::new(),
            exit_code: Some(0),
            duration_ms: None,
        },
    });
    tick(cx);
    assert!(cx.debug_bounds("background-running-0").is_none());
    assert!(cx.debug_bounds("background-finished-0").is_some());
    assert!(
        cx.debug_bounds("tool-background-live").is_none(),
        "handed back, the row settles to plain text"
    );
    super::close_tab("panel-tab-Background", cx);
    assert!(cx.debug_bounds("background-pane").is_none());
    assert!(cx.debug_bounds("panel-background").is_none(), "nothing runs");
}

/// A next-steps box is used once: a double-click sends once, and the used box
/// draws nothing.
#[gpui::test]
fn used_next_steps_send_once_and_draw_nothing(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("next-steps-used", 1);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    let send = |event: SessionEvent| fake.streams.borrow()[0].send(event).unwrap();
    send(SessionEvent::ToolStarted {
        id: "w".into(),
        name: ferrite_core::next_steps::CLAUDE_NAME.into(),
        input: serde_json::json!({"next": ["Commit it", "Leave it"]}),
    });
    send(SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    });
    tick(cx);
    let step = cx.debug_bounds("next-step-w-0").unwrap().center();
    // Two presses before the sent prompt reaches the transcript.
    cx.simulate_click(step, gpui::Modifiers::none());
    cx.simulate_click(step, gpui::Modifiers::none());
    tick(cx);
    assert_eq!(fake.sent.borrow().as_slice(), ["Commit it"]);
    assert!(cx.debug_bounds("next-steps").is_none());
    assert!(cx.debug_bounds("next-step-w-0").is_none());
    assert!(cx.debug_bounds("next-step-w-1").is_none());
}

/// A box from an earlier turn is gone, whatever the operator sent since.
#[gpui::test]
fn next_steps_are_spent_once_the_thread_moves_on(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("next-steps-moved-on", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let send = |event: SessionEvent| fake.streams.borrow()[0].send(event).unwrap();
    send(SessionEvent::ToolStarted {
        id: "w".into(),
        name: ferrite_core::next_steps::CLAUDE_NAME.into(),
        input: serde_json::json!({"next": ["Commit it"]}),
    });
    send(SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    });
    tick(cx);
    assert!(cx.debug_bounds("next-step-w-0").is_some());
    view.update(cx, |view, cx| {
        let _ = view.cockpit.update(cx, |cockpit, _| cockpit.send(thread, "something else".into()));
        cx.notify();
    });
    tick(cx);
    assert!(cx.debug_bounds("next-steps").is_none());
    assert!(cx.debug_bounds("next-step-w-0").is_none());
}

/// A `next_steps` call with no step draws no box, blocked or not; an older log's
/// recap and question are not drawn either.
#[gpui::test]
fn a_next_steps_call_without_steps_draws_no_box(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("next-steps-stepless", 1);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    let send = |event: SessionEvent| fake.streams.borrow()[0].send(event).unwrap();
    send(SessionEvent::ToolStarted {
        id: "b".into(),
        name: ferrite_core::next_steps::CLAUDE_NAME.into(),
        input: serde_json::json!({
            "recap": "Stuck on a credential.",
            "ask": "Which token should I use?",
            "blocked": true,
        }),
    });
    send(SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    });
    tick(cx);
    assert!(cx.debug_bounds("next-steps").is_none());
}

/// A mode that stops asking is confirmed first; Cancel changes nothing.
#[gpui::test]
fn a_mode_that_stops_asking_waits_for_a_yes(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("mode-confirm", 1);
    *fake.native_controls.borrow_mut() = true;
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let ask = |cx: &mut gpui::VisualTestContext, view: &Entity<CockpitView>| {
        view.update_in(cx, |view, window, cx| {
            let thread = view.panes[0].thread().unwrap();
            let generation = view.cockpit.read(cx).thread(thread).unwrap().generation();
            view.request_mode(thread, generation, "bypassPermissions".into(), window, cx);
        });
    };
    let bypass = ferrite_core::SessionControl::SetPermissionMode {
        mode: "bypassPermissions".into(),
    };
    ask(cx, &view);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(!fake.controls.borrow().contains(&bypass));
    ask(cx, &view);
    cx.simulate_prompt_answer("Turn on");
    cx.run_until_parked();
    assert!(fake.controls.borrow().contains(&bypass));
}

//! Notices, toasts, sounds and system notifications.
#[allow(unused_imports)]
use super::*;

/// A rising allowance window toasts once per threshold crossed, and a
/// repeat of the same reading toasts nothing.
#[gpui::test]
fn a_window_crossing_its_threshold_toasts_once(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("allowance-warning", 1);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let report = |used_fraction: f32| SessionEvent::RateLimits {
        five_hour: Some(ferrite_core::RateLimitWindow {
            used_fraction,
            resets_at: None,
        }),
        weekly: None,
    };
    let toasts = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            use gpui::component::WindowExt as _;
            window.notifications(cx).len()
        })
    };
    let before = toasts(cx);
    for used in [0.5, 0.82, 0.83] {
        fake.streams.borrow()[0].send(report(used)).unwrap();
        tick(cx);
    }
    assert_eq!(toasts(cx), before + 1, "80% crossed once");
    fake.streams.borrow()[0].send(report(0.96)).unwrap();
    tick(cx);
    assert_eq!(toasts(cx), before + 2, "then 95%");
}

/// An important toast stays up, so the same one said again takes its place;
/// another, and one that fades, stands beside it.
#[gpui::test]
fn an_important_toast_said_again_replaces_the_last(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("important-toast", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let mut up_after = |title: &str, important| {
        view.update_in(cx, |view, window, cx| {
            use gpui::component::WindowExt as _;
            let asked = ferrite_client::cockpit::Asked::Notification {
                machine: view.cockpit.read(cx).first_machine(),
                title: title.into(),
                body: None,
                sound: None,
                important,
            };
            view.present(asked, window, cx);
            window.notifications(cx).len()
        })
    };
    let up = up_after("Memory is almost full", true);
    assert_eq!(up_after("Memory is almost full", true), up);
    assert_eq!(up_after("CPU is overloaded", true), up + 1);
    assert_eq!(up_after("Tests passed", false), up + 2);
    assert_eq!(up_after("Tests passed", false), up + 3);
}

#[gpui::test]
fn cmd_i_holds_the_list_until_escape_gives_the_keys_back(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("needs-you-escape", 1);
    let _ = core.send(core.threads()[0], "keep working".into());
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    cx.simulate_keystrokes("cmd-i");
    tick(cx);
    // An unrelated render must leave the Popover's dismiss handler focused.
    view.update(cx, |_, cx| cx.notify());
    tick(cx);
    view.read_with(cx, |view, cx| assert!(view.nav_view.read(cx).keys_held));
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert_eq!(
        *fake.interrupts.borrow(),
        0,
        "Escape only gives the list's keys back"
    );
    view.read_with(cx, |view, cx| assert!(!view.nav_view.read(cx).keys_held));
    cx.simulate_keystrokes("escape");
    assert_eq!(
        *fake.interrupts.borrow(),
        1,
        "Composer regains its interrupt key"
    );
}

#[gpui::test]
fn the_list_scrolls_to_and_opens_its_last_card(cx: &mut TestAppContext) {
    // One finish per Thread: a Thread's repeats fold into one row, so
    // a long list is many Threads.
    const THREADS: usize = 24;
    let (mut core, fake) = cockpit("needs-you-scroll", THREADS);
    for index in 0..THREADS {
        let _ = core.send(core.threads()[index], "go".into());
        fake.streams.borrow()[index]
            .send(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Completed,
                cost_usd: None,
            })
            .unwrap();
        core.pump();
    }
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(1080.)));
    tick(cx);
    let active: Vec<ThreadKey> = view.read_with(cx, |view, cx| {
        view.nav_state(cx).active.iter().map(|row| row.key).collect()
    });
    assert_eq!(active.len(), THREADS, "one card per Thread");
    let card = |thread: ThreadKey| -> &'static str {
        format!("nav-thread-{}", thread.thread().get()).leak()
    };
    let first = cx.debug_bounds(card(active[0])).unwrap();
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: first.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-10000.))),
        modifiers: gpui::Modifiers::none(),
        touch_phase: gpui::TouchPhase::default(),
    });
    cx.run_until_parked();
    let last_thread = active[THREADS - 1];
    let last = cx.debug_bounds(card(last_thread)).unwrap();
    assert!(
        last.bottom() < px(1080.),
        "the last card must scroll into the window: {last:?}"
    );
    cx.simulate_click(last.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.focused_thread(cx), Some(last_thread));
    });
}

/// A Thread that finishes off the screen is done: an unread
/// Notice until the operator lands on it — which reads it. The nav is
/// open, so nothing toasts (C8): the tree says it.
#[gpui::test]
fn a_finished_thread_is_done_until_it_is_seen(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("finished-unseen", 2);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let threads = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads());
    view.update(cx, |view, cx| view.focus_thread(threads[0], cx));
    fake.streams.borrow()[1]
        .send(SessionEvent::TextDelta {
            text: "done".into(),
        })
        .unwrap();
    fake.streams.borrow()[1]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    view.read_with(cx, |view, cx| {
        let notifications = view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine());
        assert_eq!(notifications.unread(), 1);
        assert!(notifications.attention(threads[1].thread()), "off the screen");
        assert!(!notifications.attention(threads[0].thread()));
        assert!(
            view.toasts.read(cx).inbox().toasts().is_empty(),
            "with the nav open, a finish toasts nothing"
        );
    });

    view.update(cx, |view, cx| view.focus_thread(threads[1], cx));
    tick(cx);
    view.read_with(cx, |view, cx| {
        let notifications = view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine());
        assert_eq!(notifications.unread(), 0, "landing on the Pane reads it");
        assert!(!notifications.attention(threads[1].thread()));
        assert_eq!(
            notifications.notices().count(),
            1,
            "the Inbox still lists it"
        );
    });
}

/// The tree names the Thread the toast was about: a finish off the
/// screen is **done** — the teal check, the word `done` — and landing
/// on its Pane, which shows it, reads it back to idle. A finish on the
/// screen is seen as it lands, unless the window is away: then it is
/// done until the window comes back.
#[gpui::test]
fn a_finish_is_done_until_it_is_seen(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("finished-nav-row", 2);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let threads = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads());
    view.update(cx, |view, cx| view.focus_thread(threads[0], cx));
    let finish = |at: usize| {
        fake.streams.borrow()[at]
            .send(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Completed,
                cost_usd: None,
            })
            .unwrap();
    };
    finish(1);
    tick(cx);
    view.read_with(cx, |view, cx| {
        let finished = view.thread_row(threads[1], cx);
        assert_eq!(finished.status, nav::ThreadState::Done, "off the screen");
        assert_eq!(
            finished.status.mark(),
            Some(ferrite_ui::status_mark::Mark::Dot(ferrite_ui::theme::OK)),
            "the green done dot, never amber"
        );
        assert_eq!(view.thread_row(threads[0], cx).status.mark(), None, "at rest, no mark");
    });

    view.update(cx, |view, cx| view.land_on_thread(threads[1], cx));
    tick(cx);
    view.read_with(cx, |view, cx| {
        let read = view.thread_row(threads[1], cx);
        assert_eq!(read.status, nav::ThreadState::Rest, "seen on its Pane");
        assert_eq!(read.status.mark(), None, "its dot gone");
    });

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.deactivate_window();
    finish(1);
    tick(cx);
    let status = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.thread_row(threads[1], cx).status)
    };
    assert_eq!(
        status(&view, cx),
        nav::ThreadState::Done,
        "on the screen, but the window is away"
    );
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(status(&view, cx), nav::ThreadState::Rest, "seen on return");
}

/// A window that opens without focus has seen nothing yet: a finish on
/// its one Pane is done until the window is focused.
#[gpui::test]
fn a_window_opened_unfocused_sees_nothing_until_focused(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("finished-unfocused", 1);
    let (view, cx) = add_unfocused_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    let status = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.thread_row(view.cockpit.read(cx).threads()[0], cx).status
        })
    };
    assert_eq!(status(&view, cx), nav::ThreadState::Done, "not yet seen");
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(status(&view, cx), nav::ThreadState::Rest, "seen once focused");
}

/// A finish on the Pane the operator is already on is read as it is
/// born: it joins the Inbox, but nothing shouts.
#[gpui::test]
fn a_finish_on_the_focused_pane_is_read_at_once_and_never_toasts(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("finished-focused", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    view.read_with(cx, |view, cx| {
        let notifications = view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine());
        assert_eq!(notifications.notices().count(), 1);
        assert_eq!(notifications.unread(), 0);
    });
    view.read_with(cx, |view, cx| {
        assert!(
            view.toasts.read(cx).inbox().toasts().is_empty(),
            "no toast for the Pane in view"
        );
    });
}

/// Opening a Notice — a toast, or a row of the Inbox — lands the
/// operator on its Pane and preserves Inbox mode.
#[gpui::test]
fn opening_a_notice_lands_on_its_pane_and_reads_it(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("open-notice", 4);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    fake.streams.borrow()[2]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Error("rate limited".into()),
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    let id = view.read_with(cx, |view, cx| {
        assert_eq!(view.focused(cx), 0);
        view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine()).newest().unwrap()
    });
    view.update(cx, |view, cx| view.notice_verb(Verb::Open(view.cockpit.read(cx).first_machine(), id), cx));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.focused(cx), 2, "focus landed on the finished Pane");
        assert!(view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine()).get(id).unwrap().read);
    });
    view.update(cx, |view, cx| view.notice_verb(Verb::Dismiss(view.cockpit.read(cx).first_machine(), id), cx));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine()).notices().count(), 0);
    });
}

/// FL-18, ADR 0017: a request from a Thread off the board toasts once,
/// a second after it arrives, with the nav open or folded; pumping
/// never duplicates it, one cancelled within the second never toasts,
/// and a newer request from the same Thread replaces it.
#[gpui::test]
fn contract_request_attention_toasts_once_and_cancellation_removes_it(cx: &mut TestAppContext) {
    use ferrite_core::activity::ActivityEvent;
    // Solo on the first Thread: the second is off the board.
    let (core, fake) = cockpit("request-toast-contract", 2);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let toasts = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.toasts.read(cx).inbox().toasts().len())
    };
    let request = |name: &str| SessionEvent::DecisionRequested {
        decision: ferrite_core::Decision {
            delivery: Default::default(),
            kind: Default::default(),
            policy: Default::default(),
            id: name.into(),
            tool_use_id: name.into(),
            tool_name: name.into(),
            description: "Needs your input".into(),
            input: serde_json::json!({}),
            suggestions: vec![],
        },
    };
    let cancelled =
        |name: &str| SessionEvent::Activity(ActivityEvent::DecisionCancelled { id: name.into() });
    let off = view.read_with(cx, |view, cx| {
        view.cockpit
            .read(cx)
            .threads()
            .into_iter()
            .position(|thread| Some(thread) != view.focused_thread(cx))
            .unwrap()
    });
    fake.streams.borrow()[off].send(request("Early")).unwrap();
    tick(cx);
    assert_eq!(toasts(cx), 0, "it waits its second");
    ring(cx);
    assert_eq!(toasts(cx), 1, "with the nav open, a request still toasts");
    tick(cx);
    assert_eq!(toasts(cx), 1, "pumping must not duplicate a request toast");
    fake.streams.borrow()[off].send(cancelled("Early")).unwrap();
    tick(cx);
    assert_eq!(toasts(cx), 0, "a cancelled request takes its toast down");

    view.update(cx, |view, cx| view.set_nav_collapsed(true, cx));
    fake.streams.borrow()[off].send(request("Brief")).unwrap();
    tick(cx);
    fake.streams.borrow()[off].send(cancelled("Brief")).unwrap();
    ring(cx);
    assert_eq!(toasts(cx), 0, "gone within its second, it never toasts");

    for name in ["AskUserQuestion", "Bash"] {
        fake.streams.borrow()[off].send(request(name)).unwrap();
    }
    tick(cx);
    ring(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine()).unread(), 2);
        assert_eq!(view.toasts.read(cx).inbox().toasts().len(), 1, "one toast per Thread");
    });
    for name in ["AskUserQuestion", "Bash"] {
        fake.streams.borrow()[off].send(cancelled(name)).unwrap();
    }
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine()).unread(), 0)
    });
    assert_eq!(toasts(cx), 0, "cancelled requests leave no stale toast");
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.chimed,
            [Sound::NeedsYou, Sound::NeedsYou],
            "each toast rang once; the brief request never did"
        );
    });
}

/// ADR 0005's update (focus-notify's rule): with the window frontmost, a
/// request from a Thread whose Pane is not the focused one posts a
/// system notification beside its toast.
#[gpui::test]
fn a_request_off_the_board_posts_while_the_window_is_frontmost(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("system-notification-frontmost", 2);
    cx.update(|cx| cx.set_app_identity("com.github.josephwylie.ferrite", "Ferrite"));
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let threads = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads());
    let off = view.read_with(cx, |view, cx| {
        threads
            .iter()
            .position(|thread| Some(*thread) != view.focused_thread(cx))
            .unwrap()
    });
    fake.streams.borrow()[off].send(decision("waits")).unwrap();
    tick(cx);
    ring(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.cockpit.read(cx).window_active());
        assert_eq!(view.toasts.read(cx).inbox().toasts().len(), 1);
    });
    assert_eq!(
        cx.delivered_system_notifications()
            .iter()
            .map(|notification| notification.tag.to_string())
            .collect::<Vec<_>>(),
        [system_tag(&ferrite_core::MachineKey(None), threads[off].thread())]
    );
}

/// ADR 0017: the Thread on screen finishing while the window is away posts
/// a system notification, since nobody is looking at it; clicking it reads
/// it, and read, it leaves the notification centre.
#[gpui::test]
fn away_from_the_window_the_shown_thread_s_finish_posts_a_notification(
    cx: &mut TestAppContext,
) {
    let (core, fake) = cockpit("system-notification-shown", 1);
    cx.update(|cx| cx.set_app_identity("com.github.josephwylie.ferrite", "Ferrite"));
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let thread = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads()[0]);
    let home = ferrite_core::MachineKey(None);
    cx.deactivate_window();
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    ring(cx);
    let tags = |cx: &mut gpui::VisualTestContext| {
        cx.delivered_system_notifications()
            .iter()
            .map(|notification| notification.tag.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        tags(cx),
        [system_tag(&home, thread.thread())],
        "the Thread is on screen, but nobody is looking"
    );
    view.read_with(cx, |view, _| assert_eq!(view.chimed, [Sound::Done]));

    cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
        tag: system_tag(&home, thread.thread()).into(),
        action_id: None,
    });
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(!view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine()).attention(thread.thread()));
    });
    assert!(
        tags(cx).is_empty(),
        "read, it leaves the notification centre"
    );
}

/// ADR 0017: a request waiting while the window is away posts a system
/// notification too; clicking it lands on the request, and once read
/// it leaves the notification centre.
#[gpui::test]
fn clicking_a_request_s_system_notification_opens_it(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("system-notification-request", 2);
    cx.update(|cx| cx.set_app_identity("com.github.josephwylie.ferrite", "Ferrite"));
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let threads = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads());
    let home = ferrite_core::MachineKey(None);
    cx.deactivate_window();
    fake.streams.borrow()[1].send(decision("away")).unwrap();
    tick(cx);
    ring(cx);
    let tags = |cx: &mut gpui::VisualTestContext| {
        cx.delivered_system_notifications()
            .iter()
            .map(|notification| notification.tag.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(tags(cx), [system_tag(&home, threads[1].thread())]);
    view.read_with(cx, |view, _| assert_eq!(view.chimed, [Sound::NeedsYou]));

    cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
        tag: system_tag(&home, threads[1].thread()).into(),
        action_id: None,
    });
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.focused(cx), 1, "the click landed on its Thread");
        let request = view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine()).reading().decisions().next().unwrap();
        assert!(request.read);
        assert!(view.toasts.read(cx).inbox().toasts().is_empty());
    });
    assert!(
        tags(cx).is_empty(),
        "read, it leaves the notification centre"
    );
}

/// The Notifications page: sounds on and off, a provider's sounds, a
/// chime played and a chosen file put back to the built-in, system
/// notifications — each press a saved setting.
#[gpui::test]
fn the_notifications_page_sets_every_alert_setting(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("notifications-page", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    view.update(cx, |view, cx| {
        view.show_settings(cx).update(cx, |settings, cx| {
            settings.show(settings::PageKey::Notifications, cx);
        });
        cx.notify();
    });
    tick(cx);
    let click = |selector: &'static str, cx: &mut gpui::VisualTestContext| {
        ferrite_ui::testing::reach_setting(cx, selector);
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_click(at, gpui::Modifiers::none());
        tick(cx);
    };
    let settings = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, _| view.prefs.settings.clone())
    };
    click("settings-codex-sounds", cx);
    assert!(!settings(cx).sounds_for(Provider::Codex));
    assert!(settings(cx).sounds_for(Provider::Claude));
    click("settings-sounds", cx);
    assert!(!settings(cx).sounds_for(Provider::Claude));
    click("settings-claude-sounds", cx);
    assert!(
        !settings(cx).sounds && !settings(cx).provider_sounds(Provider::Claude),
        "a provider's switch is its own: sounds stay off"
    );
    click("settings-sounds", cx);
    assert!(!settings(cx).sounds_for(Provider::Claude));
    assert!(!settings(cx).sounds_for(Provider::Codex));
    click("settings-claude-sounds", cx);
    assert!(settings(cx).sounds_for(Provider::Claude));
    click("settings-system-notifications", cx);
    assert!(!settings(cx).system_notifications);

    click("settings-needs-you-sound-0", cx);
    view.read_with(cx, |view, _| assert_eq!(view.chimed, [Sound::NeedsYou]));
    view.update(cx, |view, cx| {
        view.change_settings(
            |s| s.set_sound_file(Sound::Done, Some("/sounds/bell.aiff".into())),
            cx,
        )
    });
    tick(cx);
    let shown = cx
        .debug_bounds("settings-fact-Finished sound")
        .expect("the chosen file's name");
    assert!(shown.size.width > px(0.));
    click("settings-done-sound-2", cx);
    assert_eq!(settings(cx).sound_file(Sound::Done), None, "built-in again");
    let saved = view.read_with(cx, |view, _| {
        ferrite_core::settings::Settings::load(&view.prefs.dir).unwrap()
    });
    assert_eq!(saved, settings(cx), "every press was saved");
}

/// Settings decide what an alert may do: sounds off, or this
/// provider muted, keeps it quiet; system notifications off posts
/// nothing. The toast stands regardless.
#[gpui::test]
fn settings_silence_sounds_and_system_notifications(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("alert-settings", 2);
    cx.update(|cx| cx.set_app_identity("com.github.josephwylie.ferrite", "Ferrite"));
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    view.update(cx, |view, _| {
        view.prefs
            .settings
            .set_provider_sounds(Provider::Claude, false);
        view.prefs.settings.system_notifications = false;
    });
    cx.deactivate_window();
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    ring(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.toasts.read(cx).inbox().toasts().len(), 1);
        assert!(view.chimed.is_empty(), "Claude is muted");
    });
    assert!(cx.delivered_system_notifications().is_empty());
}

#[gpui::test]
fn contract_request_notice_opens_its_owning_child(cx: &mut TestAppContext) {
    use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, Subject};
    let (core, fake) = cockpit("request-child-contract", 2);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let key = AgentKey::new(Provider::Claude, "native", "child");
    let mut info = AgentInfo::new(key.clone());
    info.parent = Some(Subject::Main);
    fake.streams.borrow()[1]
        .send(SessionEvent::Activity(ActivityEvent::Discovered(info)))
        .unwrap();
    fake.streams.borrow()[1]
        .send(SessionEvent::Activity(ActivityEvent::Decision {
            subject: Some(Subject::Subagent(key.clone())),
            decision: ferrite_core::Decision {
                delivery: Default::default(),
                kind: Default::default(),
                policy: Default::default(),
                id: "child-request".into(),
                tool_use_id: "tool".into(),
                tool_name: "Bash".into(),
                description: "Allow command".into(),
                input: serde_json::json!({}),
                suggestions: vec![],
            },
        }))
        .unwrap();
    tick(cx);
    let id = view.read_with(cx, |view, cx| {
        view.cockpit
            .read(cx)
            .notifications(view.cockpit.read(cx).first_machine())
            .decisions()
            .next()
            .unwrap()
            .id
            .clone()
    });
    view.update(cx, |view, cx| {
        view.notice_verb(Verb::OpenDecision(view.cockpit.read(cx).first_machine(), id.clone()), cx)
    });
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.focused(cx), 1);
        assert_eq!(
            view.panes[view.focused(cx)].read(cx).selected,
            Subject::Subagent(key.clone())
        );
        assert!(view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine()).decision(&id).unwrap().read);
        assert!(!view.nav_view.read(cx).keys_held);
    });
}

#[gpui::test]
fn inbox_tracks_open_threads_independently_of_notices(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("inbox-lifecycle", 2);
    let threads = core.threads();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let inbox = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.listed_inbox(cx)
                .iter()
                .map(|row| row.thread)
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        inbox(cx).len(),
        2,
        "idle open Threads need handling without Notices"
    );
    view.update(cx, |view, _| view.facts.fixture_forget_last_used(threads[0]));
    assert_eq!(inbox(cx).len(), 2, "an unknown age cannot hide Inbox work");
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "working".into(),
        })
        .unwrap();
    tick(cx);
    assert_eq!(inbox(cx), vec![threads[1]]);
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    view.update(cx, |view, cx| {
        view.focus_thread(threads[0], cx);
        view.cockpit.update(cx, |cockpit, _| cockpit.mark_notices_read());
        view.focus_thread(threads[1], cx);
    });
    tick(cx);
    assert_eq!(inbox(cx).len(), 2, "reading and leaving is not finishing");
    view.update(cx, |view, cx| {
        let keys: Vec<ThreadKey> = threads.iter().map(|thread| *thread).collect();
        view.park_listed(&keys, cx)
    });
    tick(cx);
    assert!(inbox(cx).is_empty(), "Park finishes handling");
}

#[gpui::test]
fn the_list_empty_over_working_then_a_decision_parks_from_the_keyboard(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("inbox-empty-working", 3);
    let threads = core.threads();
    for thread in &threads {
        let _ = core.send(*thread, "go".into());
    }
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    cx.simulate_keystrokes("cmd-i");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.listed_inbox(cx).is_empty());
        assert_eq!(view.nav_state(cx).working.len(), 3);
    });
    assert!(cx.debug_bounds("nav-empty").is_some());
    assert!(cx.debug_bounds("nav-shelf-working").is_some());
    fake.streams.borrow()[1]
        .send(decision("inbox-approval"))
        .unwrap();
    tick(cx);
    view.update(cx, |view, cx| {
        let rows = view.listed_inbox(cx);
        assert_eq!(rows.len(), 1, "Decision takes precedence over work");
        assert_eq!(rows[0].thread, threads[1]);
        if let RowTarget::Decision(id) = &rows[0].target {
            view.notice_verb(Verb::DismissDecision(view.cockpit.read(cx).first_machine(), id.clone()), cx);
        }
    });
    tick(cx);
    assert_eq!(
        view.read_with(cx, |view, cx| view.listed_inbox(cx).len()),
        1
    );
    // Park the only Active card; the two agents still working remain.
    cx.simulate_keystrokes("home cmd-w");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.listed_inbox(cx).is_empty());
        assert_eq!(view.nav_state(cx).working.len(), 2);
        assert_eq!(view.cockpit.read(cx).parked().unwrap(), vec![threads[1]]);
    });
    assert!(cx.debug_bounds("nav-empty").is_some());
    assert!(cx.debug_bounds("nav-shelf-working").is_some());
}

/// ⌘W while the list holds the keys parks the cursor's card, and the
/// cursor goes with its Thread into the folded Parked shelf, so the next
/// move starts over from the top.
#[gpui::test]
fn the_keyboard_parks_the_cursors_card_and_the_cursor_follows_it(cx: &mut TestAppContext) {
    let (core, _) = cockpit("inbox-park-cursor", 3);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let active: Vec<ThreadKey> = view.read_with(cx, |view, cx| {
        view.nav_state(cx).active.iter().map(|row| row.key).collect()
    });
    assert_eq!(active.len(), 3);
    cx.simulate_keystrokes("cmd-i down cmd-w");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).parked().unwrap(), vec![active[1]]);
        assert_eq!(view.listed_inbox(cx).len(), 2);
        assert_eq!(
            view.nav_view.read(cx).cursor.as_ref().map(|cursor| cursor.item),
            Some(nav::NavItem::Thread(active[1])),
            "the cursor follows its Thread into the Parked shelf"
        );
    });
    cx.simulate_keystrokes("up down cmd-w");
    tick(cx);
    assert_eq!(
        view.read_with(cx, |view, cx| view.listed_inbox(cx).len()),
        1
    );
    cx.simulate_keystrokes("home cmd-w");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.listed_inbox(cx).is_empty());
        assert_eq!(view.cockpit.read(cx).parked().unwrap().len(), 3);
    });
}

#[gpui::test]
fn inbox_followup_returns_to_work_and_repeated_finishes_stay_one_row(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("inbox-followup", 1);
    cx.update(|cx| cx.bind_keys([KeyBinding::new("enter", Submit, None)]));
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    for _ in 0..2 {
        cx.simulate_input("continue");
        cx.simulate_keystrokes("enter");
        tick(cx);
        assert!(view.read_with(cx, |view, cx| view.listed_inbox(cx).is_empty()));
        fake.streams.borrow()[0]
            .send(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Completed,
                cost_usd: None,
            })
            .unwrap();
        tick(cx);
        assert_eq!(
            view.read_with(cx, |view, cx| view.listed_inbox(cx).len()),
            1
        );
    }
    view.update(cx, |view, cx| {
        let id = view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine()).notices().next().unwrap().id;
        view.notice_verb(Verb::Dismiss(view.cockpit.read(cx).first_machine(), id), cx);
        assert_eq!(
            view.listed_inbox(cx).len(),
            1,
            "dismissal is notification housekeeping"
        );
    });
    tick(cx);
    assert!(
        view.read_with(cx, |view, cx| view.toasts.read(cx).inbox().toasts().is_empty()),
        "watched results never alert"
    );
}

#[gpui::test]
fn stopped_failures_and_interruptions_remain_inbox(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("inbox-stopped", 2);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    for (index, outcome) in [
        ferrite_core::TurnOutcome::Interrupted,
        ferrite_core::TurnOutcome::Error("provider failed".into()),
    ]
    .into_iter()
    .enumerate()
    {
        fake.streams.borrow()[index]
            .send(SessionEvent::TextDelta {
                text: "working".into(),
            })
            .unwrap();
        fake.streams.borrow()[index]
            .send(SessionEvent::TurnEnded {
                outcome,
                cost_usd: None,
            })
            .unwrap();
    }
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.listed_inbox(cx).len(), 2);
        assert!(view.nav_state(cx).working.is_empty());
    });
}

#[gpui::test]
fn main_completion_waits_for_working_descendants_before_inbox(cx: &mut TestAppContext) {
    use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, AgentStatus, Subject};
    let (core, fake) = cockpit("inbox-descendants", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let key = AgentKey::new(Provider::Claude, "native", "inbox-child");
    let mut info = AgentInfo::new(key.clone());
    info.parent = Some(Subject::Main);
    for event in [
        ActivityEvent::Discovered(info),
        ActivityEvent::Status {
            key: key.clone(),
            state: AgentStatus::Working,
        },
    ] {
        fake.streams.borrow()[0]
            .send(SessionEvent::Activity(event))
            .unwrap();
    }
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    assert!(view.read_with(cx, |view, cx| view.listed_inbox(cx).is_empty()));
    fake.streams.borrow()[0]
        .send(SessionEvent::Activity(ActivityEvent::Status {
            key,
            state: AgentStatus::Idle,
        }))
        .unwrap();
    tick(cx);
    assert_eq!(
        view.read_with(cx, |view, cx| view.listed_inbox(cx).len()),
        1
    );
}

#[gpui::test]
fn inbox_completion_keeps_keyboard_park_on_the_selected_thread(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("inbox-cursor-identity", 3);
    let threads = core.threads();
    let _ = core.send(threads[0], "go".into());
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    cx.simulate_keystrokes("cmd-i down");
    tick(cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cockpit.read(cx).parked().unwrap(),
            vec![threads[2]],
            "completion cannot redirect Park to another Thread"
        );
    });
}

#[gpui::test]
fn pressing_a_card_opens_its_thread_and_the_list_stays(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("inbox-stays-open", 2);
    let threads = core.threads();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let card = |thread: ThreadKey| -> &'static str {
        format!("nav-thread-{}", thread.thread().get()).leak()
    };
    cx.simulate_keystrokes("cmd-i");
    tick(cx);
    let row = cx.debug_bounds(card(threads[1])).unwrap();
    cx.simulate_click(row.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.focused_thread(cx), Some(threads[1]));
    });
    assert!(cx.debug_bounds(card(threads[0])).is_some(), "the list stays");
    fake.streams.borrow()[0]
        .send(decision("stay-in-inbox"))
        .unwrap();
    tick(cx);
    let row = cx.debug_bounds(card(threads[0])).unwrap();
    cx.simulate_click(row.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.focused_thread(cx), Some(threads[0]));
    });
    assert!(cx.debug_bounds(card(threads[1])).is_some(), "the list stays");
}

#[gpui::test]
fn snooze_hides_a_thread_until_woken_and_new_decisions_wake_it(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("inbox-snooze", 2);
    let threads = core.threads();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    view.update(cx, |view, cx| {
        view.cockpit
            .update(cx, |cockpit, _| cockpit.snooze_thread(
                threads[0],
                Some(ferrite_core::clock::system_time() + Duration::from_secs(3600)),
            ).now())
            .unwrap()
    });
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(!view
            .listed_inbox(cx)
            .iter()
            .any(|row| row.thread == threads[0]));
        assert_eq!(view.nav_state(cx).snoozed.len(), 1);
    });
    fake.streams.borrow()[0]
        .send(decision("wake-snoozed-thread"))
        .unwrap();
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view
            .listed_inbox(cx)
            .iter()
            .any(|row| row.thread == threads[0]));
        assert!(view.nav_state(cx).snoozed.is_empty());
    });
}

#[gpui::test]
fn working_shelf_starts_folded_and_opens_to_cards(cx: &mut TestAppContext) {
    let (mut core, _) = cockpit("working-shelf", 2);
    let thread = core.threads()[0];
    let other = core.threads()[1];
    let _ = core.send(thread, "work".into());
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    without_checkouts(&view, cx);
    view.update(cx, |view, cx| view.focus_thread(other, cx));
    tick(cx);
    cx.simulate_keystrokes("cmd-i");
    tick(cx);
    let key: &'static str = format!("nav-thread-{}", thread.thread().get()).leak();
    assert!(
        cx.debug_bounds(key).is_none(),
        "Working is hidden by default"
    );
    let heading = cx.debug_bounds("nav-shelf-working").unwrap();
    cx.simulate_click(heading.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(
        cx.debug_bounds(key).unwrap().size.height,
        px(ferrite_ui::theme::ROW)
    );
    let heading = cx.debug_bounds("nav-shelf-working").unwrap();
    cx.simulate_click(heading.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds(key).is_none());
}

#[gpui::test]
fn snooze_expiry_returns_threads_without_an_alert(cx: &mut TestAppContext) {
    let clock = hold_wall_clock();
    let (core, _) = cockpit("snooze-expiry", 1);
    let thread = core.threads()[0];
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    view.update(cx, |view, cx| {
        view.cockpit
            .update(cx, |cockpit, _| cockpit.snooze_thread(
                thread,
                Some(ferrite_core::clock::system_time() + Duration::from_secs(3600)),
            ).now())
            .unwrap();
        cx.notify();
    });
    tick(cx);
    assert!(view.read_with(cx, |view, cx| view.listed_inbox(cx).is_empty()));
    clock.advance(Duration::from_secs(3601));
    // The in-process Engine wakes a snooze as the pump runs, which an idle
    // window's fallback does (ADR 0041).
    cx.executor().advance_clock(PUMP_FALLBACK);
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.listed_inbox(cx).len(), 1);
        assert!(view.toasts.read(cx).inbox().toasts().is_empty());
    });
}

#[gpui::test]
fn custom_snooze_keeps_invalid_input_and_closes_when_leaving_inbox(cx: &mut TestAppContext) {
    let (core, _) = cockpit("snooze-custom", 1);
    let thread = core.threads()[0];
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let key = thread;
            view.nav_view
                .update(cx, |nav, cx| nav.edit_snooze(key, window, cx))
        })
    });
    tick(cx);
    view.update(cx, |view, cx| {
        view.nav_view
            .read(cx)
            .snooze_line()
            .unwrap()
            .clone()
            .update(cx, |line, cx| line.set("nonsense".into(), cx));
    });
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(view.read_with(cx, |view, cx| view
        .nav_view
        .read(cx)
        .snooze
        .as_ref()
        .unwrap()
        .error
        .is_some()));
    cx.simulate_keystrokes("cmd-b");
    tick(cx);
    assert!(view.read_with(cx, |view, cx| view.nav_view.read(cx).snooze.is_none()));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let key = thread;
            view.nav_view
                .update(cx, |nav, cx| nav.edit_snooze(key, window, cx))
        })
    });
    tick(cx);
    cx.simulate_keystrokes("cmd-i");
    tick(cx);
    assert!(view.read_with(cx, |view, cx| view.nav_view.read(cx).snooze.is_none()));
}

/// What the window says of each standing alert's place, answered alert by
/// alert in one question: in view only while the window is frontmost and
/// the alert's Thread is on the board.
#[gpui::test]
fn the_window_says_which_standing_alerts_are_in_view(cx: &mut TestAppContext) {
    use ferrite_nav::notifications::{Alert, RowTarget};
    // Solo on the first Thread: the second is off the board.
    let (core, _fake) = cockpit("toast-in-view", 2);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let (shown, off) = view.read_with(cx, |view, cx| {
        let shown = view.focused_thread(cx).expect("a Thread shown");
        let threads = view.cockpit.read(cx).threads();
        (shown, threads.into_iter().find(|thread| *thread != shown).unwrap())
    });
    let alert = |thread: ThreadKey| Alert {
        target: RowTarget::Thread(thread.thread()),
        thread,
    };
    let asked = ferrite_nav::toasts::Asked {
        presented: Default::default(),
        standing: vec![alert(shown), alert(off)],
        due: Vec::new(),
    };
    let in_view = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let tending = view.toast_tending(&asked, cx);
            tending.standing.iter().map(|standing| standing.in_view).collect::<Vec<_>>()
        })
    };
    assert_eq!(in_view(cx), [true, false], "frontmost: the board's Thread, not the other");
    cx.deactivate_window();
    tick(cx);
    assert_eq!(in_view(cx), [false, false], "in the background: neither");
}

/// Opening a request from its toast takes that toast down at once, before
/// its machine answers or the toasts tend again, and only that toast.
#[gpui::test]
fn opening_a_request_takes_only_its_toast_down_at_once(cx: &mut TestAppContext) {
    use ferrite_nav::notifications::RowTarget;
    let (core, fake) = cockpit("toast-drop", 3);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let off: Vec<usize> = view.read_with(cx, |view, cx| {
        let shown = view.focused_thread(cx);
        let threads = view.cockpit.read(cx).threads();
        (0..threads.len()).filter(|at| Some(threads[*at]) != shown).collect()
    });
    for (at, name) in off.iter().zip(["one", "two"]) {
        fake.streams.borrow()[*at].send(decision(name)).unwrap();
    }
    tick(cx);
    ring(cx);
    let alerts = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let toasts = view.toasts.read(cx).inbox().toasts();
            toasts.iter().map(|toast| toast.alert.clone()).collect::<Vec<_>>()
        })
    };
    let standing = alerts(cx);
    assert_eq!(standing.len(), 2, "a toast for each request");
    let RowTarget::Decision(id) = standing[0].target.clone() else {
        panic!("a request's toast: {:?}", standing[0]);
    };
    let machine = standing[0].thread.machine();
    // Read within the same update: before the machine answers, and before
    // the notify the open makes has the toasts tend.
    let left = view.update(cx, |view, cx| {
        view.notice_verb(Verb::OpenDecision(machine, id), cx);
        let toasts = view.toasts.read(cx).inbox().toasts();
        toasts.iter().map(|toast| toast.alert.clone()).collect::<Vec<_>>()
    });
    assert_eq!(left, [standing[1].clone()], "only the one opened went, at once");
    cx.run_until_parked();
    assert_eq!(alerts(cx), [standing[1].clone()], "and it stays gone");
}

/// A custom Snooze the field reads is asked of the window and kept: the
/// Thread's reminder is the time typed, and the field closes as the
/// machine answers.
#[gpui::test]
fn a_custom_snooze_is_kept_as_typed(cx: &mut TestAppContext) {
    let (core, _) = cockpit("snooze-custom-kept", 1);
    let thread = core.threads()[0];
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.nav_view.update(cx, |nav, cx| nav.edit_snooze(thread, window, cx))
        })
    });
    tick(cx);
    view.update(cx, |view, cx| {
        let line = view.nav_view.read(cx).snooze_line().unwrap().clone();
        line.update(cx, |line, cx| line.set("3h".into(), cx));
    });
    let asked = ferrite_core::clock::system_time();
    cx.simulate_keystrokes("enter");
    until(cx, |cx| view.read_with(cx, |view, cx| view.nav_view.read(cx).snooze.is_none()));
    let answered = ferrite_core::clock::system_time();
    let reminder = view.read_with(cx, |view, cx| {
        view.cockpit.read(cx).thread(thread).and_then(|open| open.snooze()).map(|snooze| snooze.until)
    });
    let hours = Duration::from_secs(3 * 60 * 60);
    let reminder = reminder.expect("its reminder is kept");
    assert!(
        reminder >= asked + hours && reminder <= answered + hours,
        "three hours from when it was asked: {reminder:?}"
    );
}

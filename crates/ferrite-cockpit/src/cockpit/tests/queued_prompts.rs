//! Prompts queued behind a running turn.
#[allow(unused_imports)]
use super::*;

/// Two prompts sent while the turn runs: Solo's queue strip counts them
/// (`2 messages queued`) and shows a row each, in the order they go; the
/// latest is what ↑ takes back and ⌫ drops.
#[gpui::test]
fn queued_prompts_pile_up_a_row_each(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("queued-pile", 1);
    cx.update(|cx| {
        cx.bind_keys([KeyBinding::new("enter", Submit, None)]);
    });
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "working".into(),
        })
        .unwrap();
    tick(cx);
    cx.simulate_input("first thing");
    cx.simulate_keystrokes("enter");
    tick(cx);
    cx.simulate_input("second thing");
    cx.simulate_keystrokes("enter");
    tick(cx);
    view.read_with(cx, |view, cx| {
        let open = view.cockpit.read(cx).thread(thread).unwrap();
        assert_eq!(
            open.queue()
                .iter()
                .map(|item| item.text.as_str())
                .collect::<Vec<_>>(),
            ["second thing", "first thing"]
        );
        assert_eq!(
            open.queue().first().map(|item| item.text.as_str()),
            Some("second thing")
        );
    });
    let first = cx
        .debug_bounds("queued-1")
        .expect("the first prompt is drawn");
    let latest = cx
        .debug_bounds("queued-0")
        .expect("the latest prompt is drawn");
    let count = cx
        .debug_bounds("queued-count-2")
        .expect("the strip counts both");
    assert!(first.top() >= count.bottom(), "{first:?} under {count:?}");
    assert!(
        latest.top() >= first.bottom(),
        "a row each, in the order they go: {first:?} / {latest:?}"
    );
}

/// The queued row's `⌫ unqueue` hint is a real key: Backspace on an
/// empty Composer line clears the held prompt, while with text on the
/// line it stays an editing key and the queue survives.
#[gpui::test]
fn backspace_on_an_empty_line_unqueues_the_held_prompt(cx: &mut TestAppContext) {
    let held_png = real_file("queued-held", "held.png");
    let new_png = real_file("queued-new", "new.png");
    let (core, fake) = cockpit("unqueue-key", 1);
    cx.update(|cx| {
        cx.bind_keys([
            KeyBinding::new("enter", Submit, None),
            KeyBinding::new("backspace", ferrite_pane::composer::Backspace, None),
            KeyBinding::new("up", HistoryOlder, Some("ComposerHistory")),
            KeyBinding::new("up", ferrite_pane::composer::Up, Some("Composer")),
        ]);
    });
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    // A streaming turn makes the Session busy; the next prompt queues.
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "working".into(),
        })
        .unwrap();
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(
            view.cockpit.read(cx).thread(thread).is_some_and(|open| open.busy()),
            "the premise: a turn in flight"
        );
    });
    cx.simulate_input("also this");
    cx.simulate_keystrokes("enter");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cockpit
                .read(cx)
                .thread(thread)
                .and_then(|open| open.queue().first().map(|item| item.text.as_str())),
            Some("also this")
        );
    });

    // With text on the line, Backspace edits; the queue is untouched.
    cx.simulate_input("dr");
    cx.simulate_keystrokes("backspace");
    view.read_with(cx, |view, cx| {
        assert!(
            !view.panes[0].read(cx).composer.read(cx).is_empty(),
            "backspace with text is still an editing key"
        );
        assert_eq!(
            view.cockpit
                .read(cx)
                .thread(thread)
                .and_then(|open| open.queue().first().map(|item| item.text.as_str())),
            Some("also this")
        );
    });

    // Emptied, the next Backspace is the advertised ⌫ unqueue.
    cx.simulate_keystrokes("backspace");
    view.read_with(cx, |view, cx| {
        assert!(view.panes[0].read(cx).composer.read(cx).is_empty());
        assert_eq!(
            view.cockpit
                .read(cx)
                .thread(thread)
                .and_then(|open| open.queue().first().map(|item| item.text.as_str())),
            Some("also this")
        );
    });
    cx.simulate_keystrokes("backspace");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cockpit
                .read(cx)
                .thread(thread)
                .and_then(|open| open.queue().first().map(|item| item.text.as_str())),
            None,
            "backspace on the empty line unqueues the held prompt"
        );
    });

    // Enter waits for cancellation and preserves edits/attachments made
    // while its receipt is in flight.
    view.update(cx, |view, cx| {
        view.panes[0].composer(cx).update(cx, |composer, cx| {
            composer.set(
                ferrite_core::prompt_files::compose("held", std::slice::from_ref(&held_png)),
                cx,
            )
        });
    });
    cx.simulate_keystrokes("enter");
    tick(cx);
    // The edit lands before the pump that reads the receipt: the press
    // rings for that pump, which runs once the window is idle (ADR 0041).
    cx.update(|window, cx| {
        window.dispatch_keystroke(gpui::Keystroke::parse("enter").unwrap(), cx);
        view.update(cx, |view, cx| {
            view.panes[0].composer(cx).update(cx, |composer, cx| {
                composer.set(
                    ferrite_core::prompt_files::compose("new draft", std::slice::from_ref(&new_png)),
                    cx,
                )
            });
        });
    });
    tick(cx);
    view.read_with(cx, |view, cx| {
        let (text, files) =
            ferrite_core::prompt_files::split(view.panes[0].read(cx).composer.read(cx).prompt());
        assert_eq!(text, "new draft\n\nheld");
        let names: Vec<_> = files.iter().map(|file| file.file_name().unwrap()).collect();
        assert_eq!(names, ["new.png", "held.png"]);
        assert_eq!(files[0], new_png);
    });

    // Up walks rows first, then edits the visible newest native prompt.
    view.update(cx, |view, cx| {
        view.cockpit.update(cx, |cockpit, _| cockpit.queue(thread, "earlier queued".into()));
        view.cockpit.update(cx, |cockpit, _| cockpit.queue(thread, "edit queued".into()));
        view.panes[0].composer(cx).update(cx, |composer, cx| {
            composer.set("draft\nsecond row".into(), cx)
        });
    });
    tick(cx);
    cx.simulate_keystrokes("up");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cockpit
                .read(cx)
                .thread(thread)
                .unwrap()
                .queue()
                .first()
                .map(|item| item.text.as_str()),
            Some("edit queued")
        );
        assert_eq!(view.panes[0].read(cx).composer.read(cx).text(), "draft\nsecond row");
    });
    cx.simulate_keystrokes("up");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cockpit
                .read(cx)
                .thread(thread)
                .unwrap()
                .queue()
                .first()
                .map(|item| item.text.as_str()),
            Some("earlier queued")
        );
        assert_eq!(
            view.panes[0].read(cx).composer.read(cx).text(),
            "edit queued\n\ndraft\nsecond row"
        );
    });
}

/// A prompt Codex is already steering into the running turn stands in the
/// chat and can no longer be taken back: no edit, no remove, and ⌫ on the
/// empty line leaves it be. Send now still stops the turn.
#[gpui::test]
fn a_steering_prompt_offers_no_edit_or_remove(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("queued-steering", 1);
    cx.update(|cx| {
        cx.bind_keys([KeyBinding::new(
            "backspace",
            ferrite_pane::composer::Backspace,
            None,
        )]);
    });
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let stream = fake.streams.borrow()[0].clone();
    stream
        .send(SessionEvent::TextDelta {
            text: "working".into(),
        })
        .unwrap();
    stream
        .send(SessionEvent::Queue(ferrite_core::QueueEvent::Accepted(
            ferrite_core::QueuedPrompt {
                id: "steer:fold-in".into(),
                client_id: "fold-in".into(),
                text: "fold this in".into(),
            },
        )))
        .unwrap();
    tick(cx);
    assert!(cx.debug_bounds("queued-count-1").is_none(), "nothing in the strip");
    assert!(cx.debug_bounds("transcript-unread").is_some(), "it is in the chat");
    assert!(cx.debug_bounds("unread-edit").is_none(), "no edit");
    assert!(cx.debug_bounds("unread-remove").is_none(), "no remove");
    assert!(cx.debug_bounds("unread-send-now").is_some(), "send now stays");
    cx.simulate_keystrokes("backspace");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).thread(thread).unwrap().queue().len(), 1);
    });
}

/// A Thread mid-turn whose agent folds in what it is sent, as Claude does.
pub(super) fn steerable<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, Fake, ThreadKey, &'a mut gpui::VisualTestContext) {
    let (core, fake) = cockpit(name, 1);
    *fake.folds.borrow_mut() = true;
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let _ = view.update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.send(thread, "start".into())));
    fake.streams.borrow()[0].send(SessionEvent::TextDelta { text: "working".into() }).unwrap();
    tick(cx);
    (view, fake, thread, cx)
}

/// A message sent mid-turn is in the chat at once, marked as a steer and as
/// not read, and not in the queue strip. Its Edit gives it back to the
/// Composer. Read, it is a prompt of the chat that still wears the mark.
#[gpui::test]
fn a_steer_is_in_the_chat_at_once_until_and_after_it_is_read(cx: &mut TestAppContext) {
    let (view, fake, thread, cx) = steerable("steer-in-chat", cx);
    cx.simulate_input("use the other file");
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(cx.debug_bounds("transcript-unread").is_some(), "in the chat");
    assert!(cx.debug_bounds("unread-state").is_some(), "not read yet");
    assert!(cx.debug_bounds("prompt-steer").is_some(), "marked as a steer");
    assert!(cx.debug_bounds("queued-count-1").is_none(), "not in the strip");

    let edit = cx.debug_bounds("unread-edit").expect("edit");
    cx.simulate_click(edit.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("transcript-unread").is_none(), "taken back");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.panes[0].read(cx).composer.read(cx).text(), "use the other file");
    });

    cx.simulate_keystrokes("enter");
    tick(cx);
    let id = view.read_with(cx, |view, cx| {
        view.cockpit.read(cx).thread(thread).unwrap().queue()[0].id.clone()
    });
    fake.streams.borrow()[0]
        .send(SessionEvent::Queue(ferrite_core::QueueEvent::Started {
            historical: false,
            client_id: id,
            text: Some("use the other file".into()),
        }))
        .unwrap();
    tick(cx);
    assert!(cx.debug_bounds("transcript-unread").is_none(), "read");
    assert!(cx.debug_bounds("transcript-prompt").is_some(), "a prompt of the chat");
    assert!(cx.debug_bounds("prompt-steer").is_some(), "still marked as a steer");
}

fn composed(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).text().to_string())
}

/// Closing a Thread ends its agent with messages it has not read. Each is
/// in the Composer once when the Thread is opened again, in the order they
/// would have gone: the same words sent twice are two messages.
#[gpui::test]
fn a_closed_threads_unread_messages_come_back_once_each(cx: &mut TestAppContext) {
    let (view, _fake, _thread, cx) = steerable("steer-parked", cx);
    for (text, key) in [("same", "enter"), ("later", "cmd-enter"), ("same", "enter")] {
        cx.simulate_input(text);
        cx.simulate_keystrokes(key);
        tick(cx);
    }
    cx.simulate_input("not sent");
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    assert!(view.read_with(cx, |view, _| view.panes.is_empty()), "closed");
    cx.simulate_keystrokes("cmd-o");
    tick(cx);
    tick(cx);
    assert_eq!(composed(&view, cx), "not sent\n\nsame\n\nlater\n\nsame");
    tick(cx);
    assert_eq!(composed(&view, cx), "not sent\n\nsame\n\nlater\n\nsame", "and no more after");
}

/// A Thread whose Pane goes while its message is on the way back keeps it
/// for the next one.
#[gpui::test]
fn a_message_handed_back_with_no_composer_waits_in_the_threads_draft(cx: &mut TestAppContext) {
    let (view, _fake, thread, cx) = steerable("steer-no-composer", cx);
    cx.simulate_input("not sent");
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    view.update(cx, |view, cx| view.put_handed_back(thread, "read me".into(), false, cx));
    cx.simulate_keystrokes("cmd-o");
    tick(cx);
    assert_eq!(composed(&view, cx), "not sent\n\nread me");
}

/// A Server from before it gave these back answers nothing for them, so the
/// window's own copy is the one that returns.
#[gpui::test]
fn an_older_servers_unread_message_comes_back_from_the_window(cx: &mut TestAppContext) {
    let (view, _fake, _thread, cx) = steerable("steer-older-server", cx);
    view.update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.fixture_server_gives_nothing_back()));
    cx.simulate_input("use the other file");
    cx.simulate_keystrokes("enter");
    tick(cx);
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    cx.simulate_keystrokes("cmd-o");
    tick(cx);
    tick(cx);
    assert_eq!(composed(&view, cx), "use the other file");
}

/// A long unread message clamps as the prompt it becomes: cut under its
/// fade with `Show full message`, which opens it whole, and it stays open
/// once the agent reads it.
#[gpui::test]
fn a_long_unread_message_clamps_as_a_prompt_does(cx: &mut TestAppContext) {
    let (view, fake, thread, cx) = steerable("steer-long", cx);
    let long = (0..13).map(|n| format!("Line {n}")).collect::<Vec<_>>().join("\n");
    view.update(cx, |view, cx| {
        let _ = view.cockpit.update(cx, |cockpit, _| cockpit.follow_up(thread, long, Default::default()));
    });
    tick(cx);
    let clamped = cx.debug_bounds("transcript-unread-clamped").expect("past 8 lines it clamps");
    assert_eq!(clamped.size.height, px(ferrite_ui::theme::PROMPT_CLAMP_H));
    let mark = cx.debug_bounds("prompt-steer").unwrap();
    let gap = cx.debug_bounds("transcript-unread").unwrap().left() - mark.right();
    assert_eq!(gap, px(ferrite_ui::theme::S3), "its mark stays at the bubble");
    assert_eq!(veil_foot(cx, "transcript-unread-fade"), 1., "dimmed, its words still fade out whole");
    let toggle = cx.debug_bounds("prompt-clamp-toggle").expect("Show full message");
    cx.simulate_click(toggle.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("transcript-unread-clamped").is_none(), "open, whole");
    let open = cx.debug_bounds("transcript-unread").unwrap();
    assert!(open.size.height > clamped.size.height);

    let item = view.read_with(cx, |view, cx| {
        view.cockpit.read(cx).thread(thread).unwrap().queue()[0].clone()
    });
    fake.streams.borrow()[0]
        .send(SessionEvent::Queue(ferrite_core::QueueEvent::Started {
            historical: false,
            client_id: item.id,
            text: Some(item.text),
        }))
        .unwrap();
    tick(cx);
    assert!(cx.debug_bounds("transcript-unread").is_none(), "read");
    assert!(cx.debug_bounds("prompt-clamp-toggle").is_some(), "a prompt that clamps");
    assert!(cx.debug_bounds("transcript-prompt-clamped").is_none(), "still open");
}

/// How opaque the veil named `selector` is at its foot, as last painted.
fn veil_foot(cx: &mut gpui::VisualTestContext, selector: &'static str) -> f32 {
    let at = cx.debug_bounds(selector).expect("a veil");
    cx.update(|window, _| {
        let scale = window.scale_factor();
        window
            .painted_quads()
            .into_iter()
            .filter(|quad| at.scale(scale).contains(&quad.bounds.center()))
            .filter(|quad| quad.background.as_solid().is_none())
            .map(|quad| serde_json::to_value(quad.background).unwrap()["colors"][0]["color"].take())
            .map(|color| serde_json::from_value::<gpui::Hsla>(color).unwrap().a)
            .fold(0., f32::max)
    })
}

/// A steer that is only a file has its mark beside the file, on its line.
#[gpui::test]
fn a_steer_of_files_alone_is_marked_beside_them(cx: &mut TestAppContext) {
    let (view, _fake, thread, cx) = steerable("steer-file", cx);
    let note = real_file("steer-file-note", "note.txt");
    let files = ferrite_core::prompt_files::compose("", &[note]);
    view.update(cx, |view, cx| {
        let _ = view.cockpit.update(cx, |cockpit, _| cockpit.follow_up(thread, files, Default::default()));
    });
    tick(cx);
    assert!(cx.debug_bounds("transcript-unread").is_none(), "no words, no bubble");
    let mark = cx.debug_bounds("prompt-steer").expect("marked");
    let file = cx.debug_bounds("sent-file-0").expect("its file");
    assert!(mark.right() <= file.left(), "{mark:?} left of {file:?}");
    assert!(file.top() <= mark.center().y && mark.center().y <= file.bottom(), "on its line");
}

/// ⌘⏎ does what ⏎ does not, for that message alone, whichever the setting
/// picks for ⏎.
#[gpui::test]
fn the_other_key_queues_where_enter_steers_and_the_setting_swaps_them(cx: &mut TestAppContext) {
    let (view, fake, thread, cx) = steerable("steer-or-queue", cx);
    let send = |text: &str, keys: &str, cx: &mut gpui::VisualTestContext| {
        cx.simulate_input(text);
        cx.simulate_keystrokes(keys);
        tick(cx);
        view.read_with(cx, |view, cx| {
            let open = view.cockpit.read(cx).thread(thread).unwrap();
            let texts = |items: Vec<&ferrite_core::prompt_queue::QueueItem>| {
                items.into_iter().map(|item| item.text.clone()).collect::<Vec<_>>()
            };
            (texts(open.unread().collect()), texts(open.waiting_turns().collect()))
        })
    };
    assert_eq!(send("one", "cmd-enter", cx), (vec![], vec!["one".into()]), "queued");
    assert_eq!(send("two", "enter", cx), (vec!["two".into()], vec!["one".into()]), "steered");
    view.update(cx, |view, cx| {
        view.change_settings(|settings| settings.follow_up = ferrite_core::prompt_queue::FollowUp::Queue, cx)
    });
    assert_eq!(
        send("three", "cmd-enter", cx),
        (vec!["two".into(), "three".into()], vec!["one".into()]),
        "the setting swaps the keys"
    );
    assert_eq!(
        send("four", "enter", cx),
        (vec!["two".into(), "three".into()], vec!["four".into(), "one".into()])
    );
}

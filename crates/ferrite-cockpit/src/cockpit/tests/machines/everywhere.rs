//! Another machine's Thread is usable in place, as this computer's is:
//! every verb of its row menu and the palette reaches it on its own
//! machine, and every surface that draws its records streams them.

use super::*;

/// Pump until `done`, failing with `what` if it never is.
#[track_caller]
fn until_said(
    cx: &mut gpui::VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut gpui::VisualTestContext) -> bool,
) {
    ferrite_core::doorbell::until(what, || {
        leap(cx, crate::cockpit::user_commands::ENDED_POLL);
        done(cx)
    });
}

/// box's row in the nav.
fn box_row(
    cx: &mut gpui::VisualTestContext,
    machine: MachineId,
    thread: ThreadKey,
) -> gpui::Bounds<Pixels> {
    debug_bounds(cx, format!("nav-thread-{}", on(machine, thread))).expect("box's row")
}

/// Rename from box's row menu opens the field in that row, in its title's
/// place (its words on the title's edge, its `CTL` box hung `S4` into the
/// row's gap, on the row's line), and ↵ renames the Thread on box (D1):
/// the field is drawn where the keys are sent.
#[gpui::test]
fn rename_from_a_machines_row_menu_renames_it_there(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (mut core, _fake, machines, _agents) = two_machines("row-rename", 1);
    let on_box = machines.held(1).unwrap();
    let theirs = open_on(&mut core, on_box);
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    cx.simulate_resize(gpui::size(px(1400.), px(900.)));
    until(cx, |cx| view.read_with(cx, |view, _| view.pane_for(theirs).is_some()));
    tick(cx);
    let row = box_row(cx, on_box, theirs);
    let title = debug_bounds(cx, format!("nav-title-{}", on(on_box, theirs))).expect("its title");
    cx.simulate_mouse_down(row.center(), gpui::MouseButton::Right, gpui::Modifiers::none());
    tick(cx);
    cx.simulate_keystrokes("r");
    tick(cx);
    let field = cx.debug_bounds("rename-field").expect("the rename field is drawn");
    assert!(row.contains(&field.origin), "in box's row: {field:?} {row:?}");
    assert_eq!(field.left() + px(ferrite_ui::theme::S4), title.left(), "its words on the title's edge");
    assert_eq!(field.size.height, px(ferrite_ui::theme::CTL));
    assert!((field.center().y - row.center().y).abs() <= px(0.5), "on the row's line");
    let editor = view.read_with(cx, |view, _| view.rename.shown().unwrap().1.clone());
    editor.update(cx, |editor, cx| editor.set("Renamed on box".into(), cx));
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(cx.debug_bounds("rename-field").is_none(), "it closed");
    // Read back by another client of box's Server: the title is box's.
    let mut other = another_client("row-rename");
    let on_other = other.key(theirs.thread());
    ferrite_core::doorbell::until("box never had the title", || {
        other.pump();
        other.thread(on_other).and_then(|open| open.title().map(str::to_string)).as_deref()
            == Some("Renamed on box")
    });
}

/// A side chat on box's Thread shows box's answer (D2): its fork is drawn
/// in the Panel, so box streams it as it streams a Pane's Thread. Only
/// what follows the Thread's history shows.
#[gpui::test]
fn a_side_chat_on_a_machines_thread_shows_its_answer(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (mut core, _fake, machines, agents) = two_machines("side-chat", 1);
    let on_box = machines.held(1).unwrap();
    let theirs = open_on(&mut core, on_box);
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    until(cx, |cx| view.read_with(cx, |view, _| view.pane_for(theirs).is_some()));
    view.update(cx, |view, cx| view.focus_thread(theirs, cx));
    agents.say(0, SessionEvent::TextDelta { text: "history words\n\n".into() });
    agents.say(0, SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None });
    until_said(cx, "box's Thread never answered", |cx| {
        shows(&view, theirs, "history words", cx) && !running(&view, theirs, cx)
    });

    view.update(cx, |view, cx| {
        view.open_side_chat(theirs, cx);
    });
    let fork = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| super::super::side_chat::shown_fork(view, theirs, cx))
    };
    until_said(cx, "the tab never took its fork", |cx| fork(cx).is_some());
    let fork = fork(cx).unwrap();
    assert_eq!(fork.machine(), on_box, "the fork is box's");
    until_said(cx, "box never streamed the fork's history", |cx| {
        shows(&view, fork, "history words", cx)
    });
    tick(cx);
    assert!(
        cx.debug_bounds("start-hero").is_some(),
        "the tab shows none of the history it inherited"
    );
    cx.simulate_input("what was said?");
    cx.simulate_keystrokes("enter");
    until_said(cx, "box's fork never heard the question", |_| agents.sent("what was said?"));
    agents.say(1, SessionEvent::TextDelta { text: "the side answer\n\n".into() });
    until_said(cx, "the side chat never streamed box's answer", |cx| {
        shows(&view, fork, "the side answer", cx)
    });
    tick(cx);
    assert!(cx.debug_bounds("start-hero").is_none(), "the tab shows the answer");
}

/// ⌘K lists what was said on every machine, and ⏎ on box's message opens
/// its parked Thread there.
#[gpui::test]
fn messages_of_every_machine_are_found_and_opened_there(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (mut core, _fake, machines, agents) = two_machines("messages", 1);
    let mine = core.threads()[0];
    let there = open_on(&mut core, machines.held(1).unwrap());
    let _ = core.send(mine, "where is the quayside light".into());
    let _ = core.send(there, "the quayside light is on box".into());
    // Parked before its agent has it, a prompt is the Composer's again.
    ferrite_core::doorbell::until("box's agent never had its prompt", || agents.sent("quayside light"));
    let asked = core.park(there);
    core.wait_for(asked).unwrap();
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    until_said(cx, "box's park never reached the window", |cx| {
        view.read_with(cx, |view, _| view.facts.parked().contains(&there))
    });
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    cx.simulate_input("quayside light");
    until_said(cx, "a machine never answered", |cx| {
        view.read_with(cx, |view, cx| {
            let palette = view.floats.palette.as_ref().unwrap().read(cx);
            let mut threads: Vec<_> = palette.messages().map(|message| message.thread).collect();
            threads.sort();
            threads == [mine, there]
        })
    });
    cx.simulate_input(" is on box");
    tick(cx);
    super::super::search_threads::go(&view, cx);
    until_said(cx, "box's Thread never opened", |cx| {
        view.read_with(cx, |view, cx| view.panes[view.focused(cx)].read(cx).thread() == Some(there))
    });
    until_said(cx, "its message was never shown", |cx| {
        super::super::search_threads::settled(&view, cx);
        super::super::search_threads::shown(&view, cx)
            .read_with(cx, |transcript, _| transcript.cited_painted().is_some())
    });
}

/// The nav's search finds box's open and parked Threads beside this
/// computer's, its Parked shelf lists box's parked Thread and a click
/// there revives it on box, and the shelf's Delete parked threads offers
/// exactly what the shelf lists.
#[gpui::test]
fn search_and_the_parked_shelf_hold_every_machines_threads(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (mut core, _fake, machines, agents) = two_machines("lists", 1);
    let mine = core.threads()[0];
    let on_box = machines.held(1).unwrap();
    let open_there = open_on(&mut core, on_box);
    let parked_there = open_on(&mut core, on_box);
    let renamed = core.rename_thread(mine, "Needle here");
    core.wait_for(renamed).unwrap();
    let renamed = core.rename_thread(open_there, "Needle open on box");
    core.wait_for(renamed).unwrap();
    let renamed = core.rename_thread(parked_there, "Needle parked on box");
    core.wait_for(renamed).unwrap();
    // A prompt gives its parked row an age, once its agent has it.
    let _ = core.send(parked_there, "go".into());
    ferrite_core::doorbell::until("box's agent never had its prompt", || agents.sent("go"));
    let asked = core.park(parked_there);
    core.wait_for(asked).unwrap();
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    cx.simulate_resize(gpui::size(px(1400.), px(900.)));
    until_said(cx, "box's park never reached the window", |cx| {
        view.read_with(cx, |view, _| view.facts.parked().contains(&parked_there))
    });
    tick(cx);

    let field = cx.debug_bounds("nav-search").expect("the field");
    cx.simulate_click(field.center(), gpui::Modifiers::none());
    tick(cx);
    cx.simulate_input("needle");
    tick(cx);
    let found = view.read_with(cx, |view, cx| {
        let state = view.nav_state(cx);
        let mut found: Vec<ThreadKey> =
            view.nav_view.read(cx).search_matches(&state, cx).iter().map(|row| row.key).collect();
        found.sort();
        found
    });
    let mut every = vec![mine, open_there, parked_there];
    every.sort();
    assert_eq!(found, every, "the search holds every machine's Threads");
    for thread in [open_there, parked_there] {
        assert!(
            debug_bounds(cx, format!("nav-result-{}", on(on_box, thread))).is_some(),
            "box's result"
        );
    }
    cx.simulate_keystrokes("escape");
    tick(cx);

    view.update(cx, |view, cx| view.set_shelf_open(nav::Shelf::Parked, true, cx));
    tick(cx);
    let parked = view.read_with(cx, |view, cx| {
        view.nav_state(cx).parked.iter().map(|row| row.key).collect::<Vec<_>>()
    });
    assert_eq!(parked, [parked_there], "box's parked Thread is on the shelf");
    let delete = view.read_with(cx, |view, cx| view.parked_threads(cx));
    assert_eq!(delete, parked, "Delete parked threads takes what the shelf lists");
    let row = debug_bounds(cx, format!("nav-thread-{}", on(on_box, parked_there)))
        .expect("its row on the shelf");
    let time = debug_bounds(cx, format!("nav-row-time-{}", on(on_box, parked_there)))
        .expect("its age");
    assert_eq!(
        time.right(),
        row.right() - px(ferrite_ui::theme::S4),
        "the age ends the row's right column"
    );
    cx.simulate_click(row.center(), gpui::Modifiers::none());
    until_said(cx, "box's parked Thread never revived", |cx| {
        view.read_with(cx, |view, cx| view.cockpit.read(cx).thread(parked_there).is_some())
    });
}

/// Every verb of box's row menu, and the palette's Thread verbs, act on
/// box's Thread on box (D1), as this computer's do on its own: none
/// falls on this computer's Thread, and box's menu leaves none out but
/// what only this computer's paths can do. Rename is the test above.
#[gpui::test]
fn every_row_and_palette_verb_reaches_its_threads_machine(cx: &mut TestAppContext) {
    use crate::cockpit::context_menu::Submenu;
    use crate::palette::Command;
    bind_production_keys(cx);
    let (mut core, _fake, machines, agents) = two_machines("verbs", 1);
    let mine = core.threads()[0];
    let on_box = machines.held(1).unwrap();
    let theirs = open_on(&mut core, on_box);
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    cx.simulate_resize(gpui::size(px(1400.), px(900.)));
    until(cx, |cx| view.read_with(cx, |view, _| view.pane_for(theirs).is_some()));
    agents.say(0, SessionEvent::TextDelta { text: "box's answer\n\n".into() });
    agents.say(0, SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None });
    let run = |verb: MenuVerb, cx: &mut gpui::VisualTestContext| {
        view.update_in(cx, |view, window, cx| {
            view.run_menu_verb(MenuTarget::Thread(theirs), verb, window, cx)
        });
        tick(cx);
    };
    let offers = |verb: MenuVerb, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.context_rows(MenuTarget::Thread(theirs), cx)
                .iter()
                .any(|row| matches!(row, Some((_, found)) if *found == verb))
        })
    };
    // Open, and snoozed or not; None while it is not open.
    let snoozed = |thread: ThreadKey, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.cockpit.read(cx).thread(thread).map(|open| open.snooze().is_some())
        })
    };
    let box_threads = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let threads = view.cockpit.read(cx).threads();
            threads.into_iter().filter(|thread| thread.machine() == on_box).count()
        })
    };
    let clipboard =
        |cx: &mut gpui::VisualTestContext| cx.read_from_clipboard().and_then(|item| item.text());
    for verb in [
        MenuVerb::Pin,
        MenuVerb::Rename,
        MenuVerb::NewThread,
        MenuVerb::CopyPath,
        MenuVerb::CopyLink,
        MenuVerb::RefreshPr,
        MenuVerb::Submenu(Submenu::Snooze),
        MenuVerb::Park,
        MenuVerb::Delete,
    ] {
        assert!(offers(verb, cx), "box's menu offers {verb:?}");
    }

    // Pin, on box's Thread alone.
    run(MenuVerb::Pin, cx);
    view.read_with(cx, |view, cx| assert_eq!(view.pins(cx), [theirs], "box's Thread is pinned"));
    assert!(offers(MenuVerb::Unpin, cx));
    run(MenuVerb::Unpin, cx);
    view.read_with(cx, |view, cx| assert!(view.pins(cx).is_empty(), "and unpinned"));

    // Mark as unread, while it is off screen and its Notice is read:
    // box's Notice.
    let attention = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.cockpit.read(cx).notifications(on_box).attention(theirs.thread())
        })
    };
    until_said(cx, "box never noticed its answer", attention);
    view.update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.mark_notices_read()));
    until_said(cx, "box never read its Notice", |cx| !attention(cx));
    assert!(offers(MenuVerb::MarkUnread, cx), "box's read Notice can be unread");
    run(MenuVerb::MarkUnread, cx);
    until_said(cx, "box's Notice never came back", attention);
    view.read_with(cx, |view, cx| {
        let cockpit = view.cockpit.read(cx);
        let here = cockpit.first_machine();
        assert!(!cockpit.notifications(here).attention(mine.thread()), "mine stays read");
    });

    // Open focuses it, and box streams what it shows.
    assert!(offers(MenuVerb::Focus, cx));
    run(MenuVerb::Focus, cx);
    view.read_with(cx, |view, cx| assert_eq!(view.focused_thread(cx), Some(theirs)));
    until_said(cx, "box never streamed its answer", |cx| shows(&view, theirs, "box's answer", cx));

    // Fork (the palette's, on the focused Thread) makes a Thread on box.
    let before = box_threads(cx);
    view.update_in(cx, |view, window, cx| {
        view.run_command(crate::palette::Command::Fork, window, cx)
    });
    until_said(cx, "box never forked", |cx| box_threads(cx) == before + 1);

    // New thread in this project drafts in box's Project.
    view.update(cx, |view, cx| view.focus_thread(mine, cx));
    run(MenuVerb::NewThread, cx);
    let drafted = view.read_with(cx, |view, cx| {
        view.panes[view.focused(cx)].read(cx).draft().map(|draft| draft.binding.project())
    });
    let project = view.read_with(cx, |view, cx| view.cockpit.read(cx).project_of(theirs));
    assert!(project.is_some_and(|project| project.machine() == on_box));
    assert_eq!(drafted, project, "the draft is in box's Project");

    // Its path and its link are box's.
    run(MenuVerb::CopyPath, cx);
    let path = view.read_with(cx, |view, cx| view.thread_path(theirs, cx)).expect("box's path");
    assert_eq!(clipboard(cx), Some(path.to_string_lossy().to_string()));
    run(MenuVerb::CopyLink, cx);
    assert_eq!(
        clipboard(cx),
        Some(format!("ferrite --machine box thread focus {}", theirs.thread().get()))
    );

    // Refresh PR status asks of box's Thread, once its first ask is
    // answered.
    view.update(cx, |view, _| {
        view.facts.pr_answered(theirs, None);
        view.pr_reads.asked.clear();
    });
    run(MenuVerb::RefreshPr, cx);
    view.read_with(cx, |view, _| assert_eq!(view.pr_reads.asked, [(theirs, true)]));

    // Snooze and Wake, on box.
    let preset = ferrite_core::snooze::Preset::available(ferrite_core::clock::system_time())[0].0;
    run(MenuVerb::Snooze(preset), cx);
    until_said(cx, "box never snoozed it", |cx| snoozed(theirs, cx) == Some(true));
    assert_eq!(snoozed(mine, cx), Some(false), "mine is awake");
    assert!(offers(MenuVerb::Wake, cx));
    run(MenuVerb::Wake, cx);
    until_said(cx, "box never woke it", |cx| snoozed(theirs, cx) == Some(false));
    run(MenuVerb::SnoozeCustom, cx);
    view.read_with(cx, |view, cx| {
        let editing = view.nav_view.read(cx).snooze.as_ref().map(|editor| editor.thread);
        assert_eq!(editing, Some(theirs), "Custom… snoozes box's Thread");
    });
    cx.simulate_keystrokes("escape");
    tick(cx);

    // Park, and Open resumes it on box.
    run(MenuVerb::Park, cx);
    until_said(cx, "box never parked it", |cx| {
        view.read_with(cx, |view, _| view.facts.parked().contains(&theirs))
    });
    assert_eq!(snoozed(theirs, cx), None, "parked on box");
    run(MenuVerb::Focus, cx);
    until_said(cx, "box never resumed it", |cx| snoozed(theirs, cx).is_some());

    // The palette's Thread verbs act on the focused Thread, box's.
    view.update(cx, |view, cx| view.focus_thread(theirs, cx));
    tick(cx);
    let before = box_threads(cx);
    view.update_in(cx, |view, window, cx| view.run_command(Command::Fork, window, cx));
    until_said(cx, "the palette's Fork never forked on box", |cx| box_threads(cx) == before + 1);
    view.update(cx, |view, cx| view.focus_thread(theirs, cx));
    tick(cx);
    view.update_in(cx, |view, window, cx| view.run_command(Command::ParkThread, window, cx));
    until_said(cx, "the palette's Park never parked on box", |cx| {
        view.read_with(cx, |view, _| view.facts.parked().contains(&theirs))
    });

    // Delete, last: box forgets it.
    run(MenuVerb::Delete, cx);
    until_said(cx, "box never deleted it", |cx| {
        view.read_with(cx, |view, cx| !view.cockpit.read(cx).known_threads().contains(&theirs))
    });
    assert!(snoozed(mine, cx).is_some(), "mine stays");
}

/// Parking a Thread over a Server keeps its Panel, its tabs and its side
/// chat, which come back with it. Deleting it, parked, takes them.
#[gpui::test]
fn parking_keeps_a_threads_panel_and_deleting_it_parked_takes_it(cx: &mut TestAppContext) {
    use crate::cockpit::surfaces::SurfaceId;
    bind_production_keys(cx);
    let (mut core, _fake, machines, agents) = two_machines("park-panel", 1);
    let on_box = machines.held(1).unwrap();
    let theirs = open_on(&mut core, on_box);
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    until(cx, |cx| view.read_with(cx, |view, _| view.pane_for(theirs).is_some()));
    view.update(cx, |view, cx| view.focus_thread(theirs, cx));
    agents.say(0, SessionEvent::TextDelta { text: "history words\n\n".into() });
    agents.say(0, SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None });
    until_said(cx, "box's Thread never answered", |cx| {
        shows(&view, theirs, "history words", cx) && !running(&view, theirs, cx)
    });
    view.update(cx, |view, cx| view.upsert_surface(theirs, SurfaceId::Changes, cx));
    view.update(cx, |view, cx| {
        view.open_side_chat(theirs, cx);
    });
    let fork_of = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| super::super::side_chat::shown_fork(view, theirs, cx))
    };
    until_said(cx, "the tab never took its fork", |cx| fork_of(cx).is_some());
    let fork = fork_of(cx);
    let panel = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let tabs = view.panel.surfaces.get(theirs).map(|panel| panel.tabs.clone());
            (tabs, view.panel.side_chat.read(cx).tabs(theirs))
        })
    };
    let before = panel(cx);
    assert!(
        matches!(before.0.as_deref(), Some([SurfaceId::Overview, SurfaceId::Changes, SurfaceId::SideChat(_)])),
        "{before:?}"
    );
    let park = |cx: &mut gpui::VisualTestContext| {
        view.update(cx, |view, cx| view.close_pane(PaneIdentity::Thread(theirs), cx));
        until_said(cx, "box never parked it", |cx| {
            view.read_with(cx, |view, _| view.facts.parked().contains(&theirs))
        });
        tick(cx);
    };

    park(cx);
    assert_eq!(panel(cx), before, "parked, it keeps its Panel");
    view.update(cx, |view, cx| view.revive_thread(theirs, cx));
    until_said(cx, "it never came back", |cx| view.read_with(cx, |view, _| view.pane_for(theirs).is_some()));
    tick(cx);
    assert_eq!(panel(cx), before, "and comes back with it");
    assert_eq!(fork_of(cx), fork, "on the same side chat");

    park(cx);
    view.update(cx, |view, cx| view.delete_threads(vec![theirs], |_, _, _| {}, cx));
    until_said(cx, "its side chat was left behind", |cx| {
        view.read_with(cx, |view, cx| {
            let known = view.cockpit.read(cx).known_threads();
            !known.contains(&theirs) && !known.contains(&fork.unwrap())
        })
    });
    assert_eq!(panel(cx), (None, Vec::new()), "deleted, all of it goes");
}

/// Turning box off and on again keeps its Thread's Panel as it was (D4):
/// the terminal tab, its shell ended with box and a Try again in its
/// place, and the side chat tab, on the same fork, which is still no Pane
/// or row of its own.
#[gpui::test]
fn turning_a_machine_off_and_on_keeps_its_panels_tabs(cx: &mut TestAppContext) {
    use crate::cockpit::surfaces::SurfaceId;
    bind_production_keys(cx);
    let (mut core, _fake, machines, agents) = two_machines("off-on", 1);
    let on_box = machines.held(1).unwrap();
    let theirs = open_on(&mut core, on_box);
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    until(cx, |cx| view.read_with(cx, |view, _| view.pane_for(theirs).is_some()));
    view.update(cx, |view, cx| view.focus_thread(theirs, cx));
    agents.say(0, SessionEvent::TextDelta { text: "history words\n\n".into() });
    agents.say(0, SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None });
    until_said(cx, "box's Thread never answered", |cx| {
        shows(&view, theirs, "history words", cx) && !running(&view, theirs, cx)
    });
    view.update(cx, |view, cx| view.new_terminal_surface(theirs, cx));
    view.update(cx, |view, cx| {
        view.open_side_chat(theirs, cx);
    });
    let fork_of = |owner: ThreadKey, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| super::super::side_chat::shown_fork(view, owner, cx))
    };
    until_said(cx, "the tab never took its fork", |cx| fork_of(theirs, cx).is_some());
    let fork = fork_of(theirs, cx).unwrap();
    let tabs = |thread: ThreadKey, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, _| {
            view.panel.surfaces.get(thread).map(|panel| panel.tabs.clone()).unwrap_or_default()
        })
    };
    let before = tabs(theirs, cx);
    assert!(
        matches!(before[..], [SurfaceId::Overview, SurfaceId::Terminal(_), SurfaceId::SideChat(_)]),
        "{before:?}"
    );
    let turn = |enabled: bool, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |view, cx| {
            view.prefs.settings.machines = vec![Machine { enabled, ..box_machine() }];
            view.machines_changed(cx);
        });
        tick(cx);
    };

    turn(false, cx);
    view.read_with(cx, |view, _| assert!(view.pane_for(theirs).is_none(), "box went"));
    turn(true, cx);
    let again = |thread: ThreadKey, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let saved = SavedThread { machine: on_box_key(), thread: thread.thread() };
            view.cockpit.read(cx).resolve(&saved)
        })
    };
    until_said(cx, "box's Thread never came back", |cx| {
        again(fork, cx).is_some_and(|fork| {
            view.read_with(cx, |view, cx| view.cockpit.read(cx).thread(fork).is_some())
        }) && again(theirs, cx).is_some_and(|theirs| {
            view.read_with(cx, |view, _| view.pane_for(theirs).is_some())
        })
    });
    let (theirs, fork) = (again(theirs, cx).unwrap(), again(fork, cx).unwrap());
    tick(cx);
    assert_eq!(tabs(theirs, cx), before, "box's Panel keeps its tabs");
    assert_eq!(fork_of(theirs, cx), Some(fork), "the side chat is on its fork still");
    view.read_with(cx, |view, cx| {
        assert_ne!(view.board_thread(cx), Some(fork), "the fork is not on the board");
        assert!(
            view.nav_state(cx).open_rows().all(|row| row.key != fork),
            "nor a row"
        );
        let SurfaceId::Terminal(number) = before[1] else { unreachable!() };
        assert_eq!(view.tools.terminals.read(cx).numbers(theirs), [number], "the terminal tab has its shell's place");
    });
    view.update(cx, |view, cx| {
        view.focus_thread(theirs, cx);
        view.activate_surface(theirs, &before[1], cx);
    });
    tick(cx);
    assert!(cx.debug_bounds("terminal-retry").is_some(), "the ended shell offers Try again");
}

/// The focused Pane's draft, as its band aims it.
fn drafted(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<ProjectKey> {
    view.read_with(cx, |view, cx| {
        view.panes.get(view.focused(cx))?.read(cx).draft().map(|draft| draft.binding.project())
    })
}

/// With box turned off, a new Thread starts on this computer (the
/// checker's no-Project start): a draft aimed at box's Project goes with
/// box, its words kept, and nothing the window guesses with names box's
/// Projects, so ⌘N drafts here and its send starts here, where the draft
/// left standing was refused ("re-pick it"). Back on, box's draft is back,
/// its words as they were.
#[gpui::test]
fn with_a_machine_off_a_new_thread_starts_on_this_computer(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (mut core, fake, machines, _agents) = two_machines("no-project", 1);
    let mine = core.threads()[0];
    let on_box = machines.held(1).unwrap();
    let theirs = open_on(&mut core, on_box);
    let asked = core.park(mine);
    core.wait_for(asked).unwrap();
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    cx.simulate_resize(gpui::size(px(1400.), px(900.)));
    until(cx, |cx| view.read_with(cx, |view, _| view.pane_for(theirs).is_some()));
    let boxes = view.read_with(cx, |view, cx| view.cockpit.read(cx).project_of(theirs)).unwrap();
    view.update(cx, |view, cx| view.open_draft_in_project(boxes, cx));
    tick(cx);
    assert_eq!(drafted(&view, cx), Some(boxes));
    cx.simulate_input("for box");
    tick(cx);
    let turn = |enabled: bool, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |view, cx| {
            view.prefs.settings.machines = vec![Machine { enabled, ..box_machine() }];
            view.machines_changed(cx);
        });
        tick(cx);
    };

    turn(false, cx);
    let here = view.read_with(cx, |view, cx| view.cockpit.read(cx).this_computer()).unwrap();
    view.read_with(cx, |view, cx| {
        assert!(
            view.panes.iter().all(|pane| pane.read(cx).draft().is_none_or(|draft| draft.binding.project().machine() != on_box)),
            "box's draft went with box"
        );
    });
    cx.simulate_keystrokes("cmd-n");
    tick(cx);
    assert_eq!(drafted(&view, cx).map(ProjectKey::machine), Some(here), "⌘N drafts on this computer");
    cx.simulate_input("hello here");
    cx.simulate_keystrokes("enter");
    until_said(cx, "the draft never started here", |_| {
        fake.sent.borrow().iter().any(|sent| sent.contains("hello here"))
    });

    turn(true, cx);
    until_said(cx, "box's draft never came back", |cx| {
        view.read_with(cx, |view, cx| {
            view.panes.iter().any(|pane| {
                pane.read(cx).draft().is_some_and(|draft| {
                    draft.binding.project().machine() != here
                        && pane.read(cx).composer.read(cx).text() == "for box"
                })
            })
        })
    });
}

/// Open on box's Connections row has Settings edit box, and the page says
/// so atop it; about this computer it says nothing.
#[gpui::test]
fn open_in_connections_names_the_machine_settings_edit(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (core, _fake, machines, _agents) = two_machines("settings-scope", 1);
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    cx.simulate_resize(gpui::size(px(1400.), px(900.)));
    view.update(cx, |view, cx| view.hide_sheet(cx));
    cx.simulate_keystrokes("cmd-,");
    tick(cx);
    let sheet = view.read_with(cx, |view, cx| view.settings_sheet(cx).expect("Settings"));
    sheet.update(cx, |sheet, cx| sheet.show(settings::PageKey::Connections, cx));
    tick(cx);
    let scope = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, _| window.debug_text("settings-scope"))
            .map(|lines| lines.join(" "))
    };
    assert_eq!(scope(cx), None, "this computer goes without saying");
    let open = connection_act(&view, "connection-open-1", cx);
    cx.update(|window, cx| open(window, cx));
    tick(cx);
    assert_eq!(scope(cx).as_deref(), Some("Applying settings on box"));
}

/// Copy conversation on box's Thread, once this window let go of its earliest
/// Blocks, copies the whole conversation, first prompt included: box's
/// Server replays the log, as this computer's does (ADR 0049).
#[gpui::test]
fn copy_conversation_on_a_machine_copies_all_of_it(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (mut core, _fake, machines, agents) = two_machines("copy-whole", 0);
    let on_box = machines.held(1).unwrap();
    let theirs = open_on(&mut core, on_box);
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    until(cx, |cx| view.read_with(cx, |view, _| view.pane_for(theirs).is_some()));
    view.update(cx, |view, cx| view.focus_thread(theirs, cx));
    prompt(&view, theirs, "the very first question", cx);
    until_said(cx, "box never took the prompt", |_| agents.sent("the very first question"));
    // Past the rows a newest page grows to, and the 512 KB one has at least.
    let calls = ferrite_core::activity::ActivityLimits::default().blocks_per_subject + 10;
    for call in 0..calls {
        let id = format!("call-{call}");
        let (name, input) = ("Bash".into(), serde_json::json!({ "command": "ls" }));
        agents.say(0, SessionEvent::ToolStarted { id: id.clone(), name, input });
        let (output, result) = ("w".repeat(500), ferrite_core::ToolResult::Opaque);
        agents.say(0, SessionEvent::ToolCompleted { id, output, is_error: false, result });
    }
    let last = "the last words";
    agents.say(0, SessionEvent::TextDelta { text: format!("{last}\n\n") });
    agents.say(0, SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None });
    until_said(cx, "box's turn never arrived", |cx| shows(&view, theirs, last, cx));
    until_said(cx, "the window keeps more than the latest", |cx| {
        view.read_with(cx, |view, cx| {
            view.cockpit.read(cx).thread(theirs).unwrap().transcript().earlier_dropped()
        })
    });

    view.update_in(cx, |view, window, cx| {
        view.run_menu_verb(MenuTarget::Pane(theirs), MenuVerb::CopyTranscript, window, cx)
    });
    let clipboard =
        |cx: &mut gpui::VisualTestContext| cx.read_from_clipboard().and_then(|item| item.text());
    until_said(cx, "nothing was copied", |cx| clipboard(cx).is_some());
    let copied = clipboard(cx).unwrap();
    assert!(copied.contains("> the very first question"), "{}", &copied[..copied.len().min(300)]);
    assert!(copied.contains(last), "and the newest words too");
}

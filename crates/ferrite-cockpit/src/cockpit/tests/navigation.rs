//! The title bar: back and forward through the UI's history (⌘[ / ⌘]),
//! and the tools at the row's right end.
use super::*;
use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, AgentStatus, Subject};

fn shown(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<ThreadKey> {
    view.read_with(cx, |view, cx| view.focused_thread(cx))
}

fn ends(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> (bool, bool) {
    view.read_with(cx, |view, _| {
        (view.history.can_go_back(), view.history.can_go_forward())
    })
}

/// Claude's arrows: ⌘[ goes back to the Thread left, ⌘] forward again,
/// and each is disabled at its end.
#[gpui::test]
fn back_and_forward_walk_the_threads_shown(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("history-threads", 2);
    let threads = core.threads();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let first = shown(&view, cx).expect("a Thread shows");
    let second = *threads.iter().find(|thread| **thread != first).unwrap();
    assert_eq!(ends(&view, cx), (false, false), "nowhere to go yet");

    view.update(cx, |view, cx| view.focus_thread(second, cx));
    tick(cx);
    assert_eq!(ends(&view, cx), (true, false));

    cx.simulate_keystrokes("cmd-[");
    tick(cx);
    assert_eq!(shown(&view, cx), Some(first));
    assert_eq!(ends(&view, cx), (false, true));

    cx.simulate_keystrokes("cmd-]");
    tick(cx);
    assert_eq!(shown(&view, cx), Some(second));
    assert_eq!(ends(&view, cx), (true, false));
}

/// The arrows stand right of the traffic lights in the sidebar's head, before
/// the title, and a click on the live one steps; folding the sidebar leaves
/// them where they were, the title still clear of them; they show on the
/// empty board too, where back is the one thing to do.
#[gpui::test]
fn the_arrows_lead_the_head_and_step_on_a_click(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("history-arrows", 2);
    let threads = core.threads();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    tick(cx);
    let first = shown(&view, cx).unwrap();
    let second = *threads.iter().find(|thread| **thread != first).unwrap();
    view.update(cx, |view, cx| view.focus_thread(second, cx));
    tick(cx);

    let back = cx.debug_bounds("history-back").expect("the back arrow");
    let forward = cx
        .debug_bounds("history-forward")
        .expect("the forward arrow");
    let title = cx.debug_bounds("view-title").expect("the title");
    let head = cx.debug_bounds("nav-head").expect("the sidebar's head");
    assert!(
        head.contains(&back.center()) && head.contains(&forward.center()),
        "open, the arrows sit in the sidebar's head"
    );
    {
        use ferrite_ui::theme::{HEAD, WINDOW_PAD};
        assert_eq!(back.center().y, px(WINDOW_PAD + HEAD / 2.0), "the head the window's pad down");
    }
    let search = cx.debug_bounds("nav-search").expect("the search field");
    assert_eq!(search.top(), head.bottom(), "the search row under the head");
    let brand = cx.debug_bounds("nav-brand").expect("the sidebar brand");
    assert!(brand.right() < back.left(), "the brand precedes history");
    assert!(back.right() < title.left(), "the arrows come first");
    cx.simulate_click(back.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(shown(&view, cx), Some(first));

    view.update(cx, |view, cx| {
        view.columns.hold_nav_open(false);
        view.set_nav_collapsed(true, cx);
    });
    tick(cx);
    use ferrite_ui::theme::{S4, TRAFFIC_W, TRAFFIC_X};
    assert_eq!(
        cx.debug_bounds("history-back").map(|bounds| bounds.left()),
        Some(px(TRAFFIC_X + TRAFFIC_W + S4)),
        "folded, beside the traffic lights"
    );
    let title = cx.debug_bounds("view-title").expect("the title");
    let forward = cx.debug_bounds("history-forward").unwrap();
    assert!(forward.right() < title.left(), "the title clears them");

    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    assert!(
        cx.debug_bounds("history-back").is_some(),
        "on the empty board"
    );
    assert!(cx.debug_bounds("view-title").is_none());
}

/// An arrow at its end takes no press, and its tooltip still shows, so
/// its chord is learnt there too.
#[gpui::test]
fn an_arrow_at_its_end_takes_no_press(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("history-spent-arrow", 2);
    let threads = core.threads();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    tick(cx);
    let first = shown(&view, cx).unwrap();
    let second = *threads.iter().find(|thread| **thread != first).unwrap();
    view.update(cx, |view, cx| view.focus_thread(second, cx));
    tick(cx);
    assert_eq!(ends(&view, cx), (true, false));

    let forward = cx.debug_bounds("history-forward").expect("the forward arrow");
    cx.simulate_click(forward.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(shown(&view, cx), Some(second), "the spent arrow steps nowhere");
    cx.simulate_mouse_move(forward.center(), None, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        forward.center() + gpui::point(px(1.), px(0.)),
        None,
        gpui::Modifiers::none(),
    );
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(cx.debug_bounds("tooltip").is_some(), "its tooltip shows at the end too");
}

/// A parked Thread is somewhere to go back to: the step revives it.
#[gpui::test]
fn back_revives_a_parked_thread(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("history-parked", 2);
    let threads = core.threads();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let first = shown(&view, cx).unwrap();
    let second = *threads.iter().find(|thread| **thread != first).unwrap();
    view.update(cx, |view, cx| view.focus_thread(second, cx));
    tick(cx);
    view.update(cx, |view, cx| {
        view.close_pane(PaneIdentity::Thread(second), cx)
    });
    tick(cx);
    assert_eq!(shown(&view, cx), Some(first), "parking shows the other");

    cx.simulate_keystrokes("cmd-[");
    tick(cx);
    assert_eq!(shown(&view, cx), Some(second), "back opened it again");
}

/// Opening a Subagent is a place: ⌘[ goes from it back to Main.
#[gpui::test]
fn back_goes_from_a_subagent_to_main(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("history-subagent", 1);
    let thread = core.threads()[0];
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let agent = AgentKey::new(Provider::Claude, "native", "helper");
    let mut info = AgentInfo::new(agent.clone());
    info.parent = Some(Subject::Main);
    let stream = &fake.streams.borrow()[0];
    stream
        .send(SessionEvent::Activity(ActivityEvent::Discovered(info)))
        .unwrap();
    stream
        .send(SessionEvent::Activity(ActivityEvent::Status {
            key: agent.clone(),
            state: AgentStatus::Working,
        }))
        .unwrap();
    tick(cx);
    let subject = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.panes[0].read(cx).selected.clone())
    };
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.select_subject(thread, Subject::Subagent(agent.clone()), window, cx)
        })
    });
    tick(cx);

    cx.simulate_keystrokes("cmd-[");
    tick(cx);
    assert_eq!(subject(&view, cx), Subject::Main);
    cx.simulate_keystrokes("cmd-]");
    tick(cx);
    assert_eq!(subject(&view, cx), Subject::Subagent(agent));
}

/// The title tools (only the Panel's door now, ADR 0039 as amended) end
/// the Pane's own head, against the Panel while it shows and at the
/// content card's edge once it hides; the head leaves their room.
#[gpui::test]
fn the_title_tools_stand_against_the_panel(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("title-tools", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    view.update(cx, |view, cx| {
        view.prefs.settings.panel_shown = true;
        cx.notify();
    });
    tick(cx);
    let panel = cx.debug_bounds("panel").expect("the panel");
    let tools = cx.debug_bounds("title-tools").expect("the tools");
    assert!(cx.debug_bounds("panel-toggle").is_some(), "the rail's door");
    assert!(tools.right() <= panel.left(), "against the Panel: {tools:?} {panel:?}");
    hide_panel(&view, cx);
    tick(cx);
    let head = cx.debug_bounds("view-head").unwrap();
    let title = cx.debug_bounds("view-title").unwrap();
    let moved = cx.debug_bounds("title-tools").unwrap();
    assert!(moved.left() > tools.left(), "out to the card's edge: {moved:?}");
    assert!(moved.right() <= px(1600. - ferrite_ui::theme::WINDOW_PAD));
    let tools = moved;
    assert!(title.right() < tools.left(), "the title runs short of them");
    assert!(head.right() >= cx.debug_bounds("panel-toggle").unwrap().right());
}

/// The prototype's head: the Solo head reads project / title, `/`
/// between. The project starts a new Thread in it; the title carries no
/// chevron; a right-click anywhere on the head opens the Thread's menu.
#[gpui::test]
fn the_solo_head_is_a_project_then_title_breadcrumb(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("head-breadcrumb", 1);
    let thread = core.threads()[0];
    let here = core.project_of(thread).expect("a bound Thread");
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let project = cx.debug_bounds("view-head-project").expect("the project");
    let slash = cx.debug_bounds("view-head-separator").expect("a `/`");
    let title = cx.debug_bounds("view-title").expect("the title");
    assert!(
        project.right() <= slash.left() && slash.right() <= title.left(),
        "project / title: {project:?} {slash:?} {title:?}"
    );
    assert!(
        cx.debug_bounds("project-badge").is_none_or(|badge| !project.contains(&badge.center())),
        "the project is its words alone, as the prototype's head has it"
    );
    for pointer in [None, Some(title.center())] {
        if let Some(at) = pointer {
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            tick(cx);
        }
        assert!(
            cx.debug_bounds("view-title-chevron-shown").is_none(),
            "the title is its words alone, as the prototype's `.title` button"
        );
    }

    cx.simulate_mouse_down(title.center(), gpui::MouseButton::Right, gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, _| {
        assert!(
            view.context_menu()
                .is_some_and(|menu| menu.target == MenuTarget::Thread(thread)),
            "right-click opens the Thread's menu"
        );
    });
    view.update(cx, |view, cx| {
        view.close_popup(cx);
    });
    tick(cx);

    cx.simulate_click(project.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, cx| {
        let draft = view.panes[view.focused(cx)].read(cx).draft().expect("a new Thread");
        assert_eq!(draft.binding.project(), here, "in the head's project");
    });
}

#[gpui::test]
fn deferred_preview_follows_its_pane_after_reflow(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("deferred-preview-reflow", 3);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let source = view.read_with(cx, |view, _| view.panes[1].identity);
    let checkout = view.read_with(cx, |view, cx| view.thread_path(source.thread().unwrap(), cx).unwrap());
    let path = checkout.join("Cargo.toml");
    std::fs::copy(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"), &path).unwrap();
    let source = view.update(cx, |view, cx| {
        let first = view.panes[0].identity;
        let source = view.panes[1].identity;
        view.focus_pane(2, cx);
        view.open_preview_from(1, path.clone(), Some(3), cx);
        view.close_pane(first, cx);
        assert_eq!(view.index_of(source), Some(0));
        source
    });
    tick(cx);

    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).roster().focused(), Some(source));
        let thread = source.thread().unwrap();
        assert_eq!(view.tools.files.read(cx).active_path(thread), Some(path));
        assert_eq!(
            view.active_surface(thread),
            Some(super::super::surfaces::SurfaceId::Files)
        );
        assert!(view
            .panes
            .iter()
            .filter(|pane| pane.identity != source)
            .all(|pane| !pane.read(cx).preview.is_open()
                && pane
                    .thread()
                    .is_none_or(|thread| view.tools.files.read(cx).active_path(thread).is_none())));
    });
}

#[gpui::test]
fn deferred_preview_for_a_closed_pane_is_dropped(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("deferred-preview-closed", 3);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let focused = view.update(cx, |view, cx| {
        let source = view.panes[1].identity;
        let focused = view.panes[2].identity;
        view.focus_pane(2, cx);
        view.open_preview_from(1, path, None, cx);
        view.close_pane(source, cx);
        focused
    });
    tick(cx);

    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).roster().focused(), Some(focused));
        assert!(view.panes.iter().all(|pane| !pane.read(cx).preview.is_open()
            && pane
                .thread()
                .is_none_or(|thread| view.tools.files.read(cx).active_path(thread).is_none())));
    });
}

/// A script's `ferrite thread focus` reaches the window as the Server's
/// Focus: the window lands on that Thread on its next pump, with nothing
/// else moving to redraw it.
#[gpui::test]
fn a_focus_the_server_asks_for_shows_at_once(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("asked-focus", 2);
    let threads = core.threads();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let drawn = |thread: ThreadKey, cx: &mut gpui::VisualTestContext| {
        cx.debug_bounds(format!("view-thread-{}", thread.thread().get()).leak()).is_some()
    };
    let first = shown(&view, cx).expect("a Thread shows");
    let second = *threads.iter().find(|thread| **thread != first).unwrap();
    assert!(drawn(first, cx) && !drawn(second, cx), "the premise: Solo on the first");
    view.update(cx, |view, cx| {
        view.cockpit
            .update(cx, |cockpit, _| cockpit.fixture_task_alert(ferrite_core::protocol::ServerMessage::Focus {
                thread: second.thread(),
                fork_of: None,
            }));
    });
    tick(cx);
    assert!(drawn(second, cx) && !drawn(first, cx), "the board shows the Thread asked for");
}

/// The shown Thread's Pane is drawn as `view-thread-<id>`, and no other
/// Thread's is: a driver reads which Thread the window shows from what it
/// drew, after a key or a Focus the Server asked for.
#[gpui::test]
fn the_shown_thread_is_drawn_by_its_id_and_no_other(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (core, _fake) = cockpit("shown-selector", 2);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let order = view.update(cx, |view, cx| {
        let order = view.thread_order(cx);
        view.focus_thread(order[0], cx);
        order
    });
    tick(cx);
    let drawn = |cx: &mut gpui::VisualTestContext| {
        order
            .iter()
            .map(|thread| debug_bounds(cx, format!("view-thread-{}", thread.thread().get())).is_some())
            .collect::<Vec<_>>()
    };
    assert_eq!(drawn(cx), [true, false]);

    view.update(cx, |view, cx| {
        view.cockpit
            .update(cx, |cockpit, _| cockpit.fixture_task_alert(ferrite_core::protocol::ServerMessage::Focus {
                thread: order[1].thread(),
                fork_of: None,
            }));
    });
    tick(cx);
    assert_eq!(drawn(cx), [false, true], "a Focus the Server asked for");

    cx.simulate_keystrokes("cmd-1");
    tick(cx);
    assert_eq!(drawn(cx), [true, false], "a key");
}

/// A press and its release at `at`, the `count`th of a multi-click.
fn click_at(cx: &mut gpui::VisualTestContext, at: gpui::Point<Pixels>, count: usize) {
    press(cx, at, count);
    cx.simulate_event(gpui::MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: gpui::Modifiers::none(),
        click_count: count,
    });
    tick(cx);
}

/// A click on the view title opens the Thread's menu; a double-click
/// renames the Thread in place: the first click's menu leaves the title
/// clear, so the second press is the title's.
#[gpui::test]
fn a_double_click_on_the_view_title_renames_the_thread(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("head-title-rename", 1);
    let thread = core.threads()[0];
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let at = cx.debug_bounds("view-title").expect("the title").center();

    click_at(cx, at, 1);
    view.read_with(cx, |view, _| {
        assert!(
            view.context_menu()
                .is_some_and(|menu| menu.target == MenuTarget::Thread(thread)),
            "a click opens the Thread's menu"
        );
    });
    click_at(cx, at, 2);
    view.read_with(cx, |view, _| {
        assert!(
            matches!(view.rename.shown(), Some((RenameTarget::ViewTitle(renaming), _)) if renaming == thread),
            "the second press renames the Thread"
        );
        assert!(view.context_menu().is_none(), "and the menu is gone");
    });
}

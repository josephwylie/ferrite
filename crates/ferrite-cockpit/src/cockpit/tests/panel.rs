//! The right panel (SPEC §5.6): it follows the focused Thread in every
//! view, with no size rules; the one toggle and its setting; one scroll of
//! sections with no tabs.
use super::*;

/// A Solo window of `count` Threads at `width`, the nav held open.
fn solo<'a>(
    name: &str,
    count: usize,
    width: f32,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, &'a mut gpui::VisualTestContext) {
    let (core, _fake) = cockpit(name, count);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    own_settings(&view, name, cx);
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(width), px(900.)));
    tick(cx);
    (view, cx)
}

/// A settings file of the window's own: these tests save the toggle, and
/// the suite's windows otherwise share one file.
fn own_settings(view: &Entity<CockpitView>, name: &str, cx: &mut gpui::VisualTestContext) {
    let dir = scratch(&format!("{name}-settings"));
    std::fs::create_dir_all(&dir).unwrap();
    view.update(cx, |view, _| view.prefs.dir = dir);
}

/// The Thread the panel shows for this frame.
fn shown(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<ThreadKey> {
    view.read_with(cx, |view, cx| view.panel_thread(cx))
}

/// The Solo card's right edge, as the board laid it out.
fn card_right(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> f32 {
    let card = cx.update(|window, cx| view.read(cx).pane_rects(window, cx))[0].1;
    card.x + card.w
}

/// No size rules: shown, the panel stays at any width down to the window
/// minimum, and the board gives up its column.
#[gpui::test]
fn the_panel_never_hides_for_width(cx: &mut TestAppContext) {
    use crate::cockpit::panel::least_w;
    use ferrite_ui::theme::{SIDE_PANEL_DEFAULT_W, WINDOW_MIN_H, WINDOW_MIN_W, WINDOW_PAD};
    let (view, cx) = solo("panel-any-width", 1, 1600., cx);
    for width in [1600., 1150., 900., WINDOW_MIN_W] {
        cx.simulate_resize(gpui::size(px(width), px(900.)));
        tick(cx);
        let panel = f32::from(cx.debug_bounds("panel").expect("shown").size.width);
        assert!((least_w()..=SIDE_PANEL_DEFAULT_W).contains(&panel), "at {width}: {panel}");
        assert_eq!(card_right(&view, cx), width - WINDOW_PAD - panel, "at {width}");
    }
    cx.simulate_resize(gpui::size(px(WINDOW_MIN_W), px(WINDOW_MIN_H)));
    tick(cx);
    assert!(cx.debug_bounds("panel").is_some(), "at the window minimum");
}

/// The panel is the shown Thread's: showing another Thread switches it.
/// A draft has no Thread, so no panel and no toggle.
#[gpui::test]
fn the_panel_follows_the_shown_thread(cx: &mut TestAppContext) {
    let (view, cx) = solo("panel-follows", 2, 1600., cx);
    let threads = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads());
    view.update(cx, |view, cx| view.focus_thread(threads[0], cx));
    tick(cx);
    assert!(cx.debug_bounds("panel").is_some(), "a Thread shows it");
    assert_eq!(shown(&view, cx), Some(threads[0]));

    view.update(cx, |view, cx| view.focus_thread(threads[1], cx));
    tick(cx);
    assert_eq!(shown(&view, cx), Some(threads[1]), "it follows the Thread on screen");

    view.update(cx, |view, cx| {
        view.open_draft(DraftTarget::Main, cx)
    });
    tick(cx);
    assert!(cx.debug_bounds("panel").is_none(), "a draft has none");
    assert!(cx.debug_bounds("panel-toggle").is_none(), "nor a toggle");
}

/// With a reader open in the Pane the panel stays, for the Thread on
/// screen.
#[gpui::test]
fn the_panel_stays_with_a_reader_open(cx: &mut TestAppContext) {
    let (view, cx) = solo("panel-beside", 1, 1600., cx);
    let threads = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads());
    view.update(cx, |view, cx| view.focus_thread(threads[0], cx));
    tick(cx);
    let dir = scratch("panel-reader");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("notes.txt");
    std::fs::write(&file, "one\ntwo\n").unwrap();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_preview(file.clone(), None, window, cx)
        })
    });
    tick(cx);
    assert!(
        view.read_with(cx, |view, cx| view
            .pane_for(threads[0])
            .is_some_and(|index| view.panes[index].read(cx).preview.document().is_some())),
        "the premise: a preview open"
    );
    assert_eq!(shown(&view, cx), Some(threads[0]), "a preview keeps it");
}

/// ⌥⌘B and the toggle hide and show it, and the choice is the saved
/// setting: it holds across launches.
#[gpui::test]
fn toggle_panel_flips_the_saved_setting(cx: &mut TestAppContext) {
    let (view, cx) = solo("panel-toggle", 1, 1600., cx);
    let saved = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, _| {
            let loaded = ferrite_core::settings::Settings::load(&view.prefs.dir).unwrap();
            assert_eq!(loaded.panel_shown, view.prefs.settings.panel_shown);
            loaded.panel_shown
        })
    };
    cx.simulate_keystrokes("cmd-alt-b");
    tick(cx);
    assert!(cx.debug_bounds("panel").is_none(), "⌥⌘B hides it");
    assert!(!saved(&view, cx), "and saves that");
    assert_eq!(
        card_right(&view, cx),
        1600. - ferrite_ui::theme::WINDOW_PAD,
        "the Pane takes its width, to the content card's edge"
    );
    cx.simulate_keystrokes("cmd-alt-b");
    tick(cx);
    assert!(cx.debug_bounds("panel").is_some(), "and shows it again");
    assert!(saved(&view, cx));
    let click_toggle = |cx: &mut gpui::VisualTestContext| {
        let toggle = cx.debug_bounds("panel-toggle").expect("the toggle");
        cx.simulate_click(toggle.center(), gpui::Modifiers::none());
        tick(cx);
    };
    click_toggle(cx);
    assert!(cx.debug_bounds("panel").is_none(), "the toggle hides it");
    assert!(!saved(&view, cx));
    click_toggle(cx);
    assert!(cx.debug_bounds("panel").is_some(), "and, hidden, shows it");
    assert!(saved(&view, cx));
}

/// The head's tools stand at its right end (ADR 0039): against the
/// panel while it shows, at the content card's edge once it is hidden.
fn toggle_sits_in_one_place(
    view: &Entity<CockpitView>,
    cx: &mut gpui::VisualTestContext,
    which: &str,
) {
    use ferrite_ui::theme::SIDE_PANEL_DEFAULT_W;
    use ferrite_ui::theme::{CAPTION_W, S4, WINDOW_PAD};
    let panel = cx.debug_bounds("panel").expect("shown");
    let tools = cx.debug_bounds("title-tools").expect("the tools");
    assert!(cx.debug_bounds("panel-toggle").is_some(), "{which}: the rail's door");
    let head = cx.debug_bounds("view-head").expect("the view head");
    assert_eq!(head.right(), px(1600. - WINDOW_PAD - SIDE_PANEL_DEFAULT_W), "{which}: head stops");
    assert_eq!(head.right(), panel.left(), "{which}: at the panel");
    assert_eq!(tools.right(), head.right() - px(S4), "{which}: at the head's end");
    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    tick(cx);
    assert!(cx.debug_bounds("panel").is_none());
    let head = cx.debug_bounds("view-head").unwrap();
    assert_eq!(head.right(), px(1600. - WINDOW_PAD), "{which}: the head runs to the card's edge");
    let hidden = cx.debug_bounds("title-tools").expect("the tools stay");
    // Where the app draws its own titlebar, its caption buttons stand over
    // the card's corner, and the tools stop short of them instead.
    let end = if ferrite_ui::frame::CUSTOM {
        px(1600. - 3. * CAPTION_W)
    } else {
        head.right()
    };
    assert_eq!(hidden.right(), end - px(S4), "{which}: and its tools with it");
    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    tick(cx);
}

#[gpui::test]
fn the_solo_toggle_sits_in_one_place(cx: &mut TestAppContext) {
    let (view, cx) = solo("panel-toggle-solo", 1, 1600., cx);
    toggle_sits_in_one_place(&view, cx, "Solo");
}

/// The palette's `Toggle panel` runs the same act, wherever there is a
/// Thread for the panel.
#[gpui::test]
fn the_palette_toggles_the_panel(cx: &mut TestAppContext) {
    use crate::palette::{Act, Command};
    let (view, cx) = solo("panel-palette", 1, 1600., cx);
    let names = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.palette_command_rows(window, cx)
                .into_iter()
                .map(|row| row.name.to_string())
                .collect::<Vec<_>>()
        })
    });
    assert!(names.iter().any(|name| name == "Toggle panel"), "{names:?}");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.run_palette_act(Act::Command(Command::TogglePanel), window, cx)
        })
    });
    tick(cx);
    assert!(cx.debug_bounds("panel").is_none(), "the command hides it");
    assert!(view.read_with(cx, |view, _| !view.prefs.settings.panel_shown));
}

/// A Thread's Panel opens on its Overview tab, one scroll of sections:
/// Environment, then Changes and Context once they have something to say
/// (no filler line stands in for them). Opening it from hidden shows it.
#[gpui::test]
fn the_overview_is_one_scroll_of_sections(cx: &mut TestAppContext) {
    let (view, cx) = solo("panel-sections", 1, 1600., cx);
    let thread = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads()[0]);
    for section in ["panel-environment-head", "panel-environment-machine"] {
        assert!(cx.debug_bounds(section).is_some(), "{section}");
    }
    for section in ["panel-changes-head", "panel-context-head"] {
        assert!(cx.debug_bounds(section).is_none(), "empty: {section}");
    }
    assert!(cx.debug_bounds("panel-tab-Overview").is_some(), "its one tab");
    assert!(cx.debug_bounds("panel-pr").is_none(), "no pull request yet");

    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    tick(cx);
    assert!(cx.debug_bounds("panel").is_none());
    view.update(cx, |view, cx| view.open_panel(thread, cx));
    tick(cx);
    assert!(cx.debug_bounds("panel").is_some(), "opening it shows it");
}

/// The pull request is a row in Changes once one exists, and the panel
/// snaps open and shut: its width is its own or nothing, from the first
/// frame.
#[gpui::test]
fn the_pull_request_is_a_row_in_changes(cx: &mut TestAppContext) {
    use ferrite_ui::theme::SIDE_PANEL_DEFAULT_W;
    let (view, cx) = solo("panel-pr-row", 1, 1600., cx);
    let thread = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads()[0]);
    view.update(cx, |view, cx| {
        view.facts.pr_answered(thread, Some(pr_with_checks()));
        cx.notify();
    });
    tick(cx);
    let row = cx.debug_bounds("panel-pr").expect("the PR row");
    let changes = cx.debug_bounds("panel-changes-head").unwrap();
    assert!(row.top() > changes.top(), "under Changes");

    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("panel").is_none(), "shut at once");
    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    cx.run_until_parked();
    let panel = cx.debug_bounds("panel").expect("open at once");
    assert_eq!(panel.size.width, px(SIDE_PANEL_DEFAULT_W));
}

/// The Context section reads the shown Thread's context, live: another
/// Thread's usage is not this panel's, and showing that Thread brings its
/// reading. It is the one context meter: the panel has no foot.
#[gpui::test]
fn the_context_section_reads_the_shown_threads_context(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("panel-context", 2);
    let threads = core.threads().to_vec();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    view.update(cx, |view, cx| view.focus_thread(threads[0], cx));
    tick(cx);
    fake.streams.borrow()[1]
        .send(SessionEvent::TokenUsage {
            total_tokens: 99_000,
            input_tokens: 99_000,
            cached_input_tokens: 0,
            output_tokens: 0,
            reasoning_output_tokens: 0,
            context_window: Some(200_000),
        })
        .unwrap();
    tick(cx);
    assert!(cx.debug_bounds("panel").is_some());
    assert!(
        cx.debug_bounds("panel-context-head").is_none(),
        "an unshown Thread's usage is not the panel's"
    );
    view.update(cx, |view, cx| view.focus_thread(threads[1], cx));
    tick(cx);
    let head = cx.debug_bounds("panel-context-head").expect("its head");
    let context = cx.debug_bounds("context-usage-current-99000").expect("its reading");
    let environment = cx.debug_bounds("panel-environment-head").unwrap();
    assert!(environment.top() < head.top() && head.top() < context.top());
}

/// Connectors, the prototype's: a row each server, `MCP · connected`
/// under its name, the word coloured only when it needs the operator.
#[gpui::test]
fn connectors_list_each_server(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("panel-connectors", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    own_settings(&view, "panel-connectors", cx);
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    let server = |name: &str, status| ferrite_core::McpServer {
        name: name.into(),
        status,
        error: None,
    };
    fake.streams.borrow()[0]
        .send(SessionEvent::McpServers {
            servers: vec![
                server("github", ferrite_core::McpStatus::Connected),
                server("linear", ferrite_core::McpStatus::NeedsAuth),
            ],
        })
        .unwrap();
    tick(cx);
    let head = cx
        .debug_bounds("panel-connectors-head")
        .expect("Connectors, with a server");
    let github = cx.debug_bounds("panel-connector-0").expect("its first row");
    let linear = cx.debug_bounds("panel-connector-1").expect("its second row");
    assert!(head.bottom() <= github.top() && github.bottom() <= linear.top());
}

/// The branch is the panel's and the details card's: the head never says
/// it, whether or not the panel shows.
#[gpui::test]
fn the_head_never_says_the_branch(cx: &mut TestAppContext) {
    let (view, cx) = solo("panel-head-branch", 1, 1600., cx);
    view.update(cx, |view, cx| {
        let thread = view.panes[0].thread().unwrap();
        view.facts.set_branches(vec![(
            thread,
            Some(ferrite_core::checkout::BranchStatus {
                branch: Some("lane-p".into()),
                ..Default::default()
            }),
        )]);
        cx.notify();
    });
    tick(cx);
    assert!(cx.debug_bounds("panel").is_some(), "the premise: it shows");
    assert!(cx.debug_bounds("view-branch").is_none(), "the panel says it");

    cx.simulate_keystrokes("cmd-alt-b");
    tick(cx);
    assert!(cx.debug_bounds("panel").is_none());
    assert!(cx.debug_bounds("view-branch").is_none(), "nor the head, hidden");
}

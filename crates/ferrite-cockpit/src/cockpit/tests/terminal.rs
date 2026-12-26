//! The Terminal Surface (`cockpit/tools/terminal.rs`, `TerminalsView`): a shell per Panel
//! tab in the Thread's folder, its menus, and `Attach as context`.
use super::*;
use crate::cockpit::surfaces::SurfaceId;

fn window<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, ThreadKey, &'a mut gpui::VisualTestContext) {
    let (view, thread, _fake, cx) = window_of(name, cx);
    (view, thread, cx)
}

/// `window`, and the agent of its Thread.
fn window_of<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, ThreadKey, Fake, &'a mut gpui::VisualTestContext) {
    let (core, fake, _checkout) = bound_cockpit(name, Provider::Claude);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1900.), px(900.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    (view, thread, fake, cx)
}

/// How long a real shell gets to answer. A loaded Windows runner has taken
/// longer than 10 seconds to start one.
const SHELL_LOST_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

fn opened(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    view.update(cx, |view, cx| view.new_terminal_surface(thread, cx));
    tick(cx);
}

fn numbers(view: &Entity<CockpitView>, thread: ThreadKey, cx: &mut gpui::VisualTestContext) -> Vec<u64> {
    view.read_with(cx, |view, cx| view.tools.terminals.read(cx).numbers(thread))
}

/// The shell the Thread's Panel shows.
fn shown_shell(
    view: &Entity<CockpitView>,
    thread: ThreadKey,
    cx: &mut gpui::VisualTestContext,
) -> Option<Entity<ferrite_terminal::TerminalView>> {
    view.read_with(cx, |view, cx| match view.active_surface(thread)? {
        SurfaceId::Terminal(number) => view.tools.terminals.read(cx).shell(thread, number),
        _ => None,
    })
}

/// Run `command` in the shown shell and wait for `needle` to be on screen.
fn run(view: &Entity<CockpitView>, thread: ThreadKey, command: &'static [u8], cx: &mut gpui::VisualTestContext) {
    let shell = shown_shell(&view, thread, cx).unwrap();
    shell.update(cx, |shell, _| shell.write(command));
}

#[gpui::test]
fn the_door_opens_a_shell_in_a_panel_tab_and_closing_it_ends_it(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-door", cx);
    opened(&view, cx);
    assert!(cx.debug_bounds("terminal-pane").is_some());
    assert!(cx.debug_bounds("terminal").is_some(), "the grid");
    assert!(cx.debug_bounds("panel-tab-Terminal-1").is_some(), "its tab");
    assert_eq!(numbers(&view, thread, cx), [1]);
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Terminal(1)));
    view.update(cx, |view, cx| view.close_surface(thread, &SurfaceId::Terminal(1), cx));
    leap(cx, std::time::Duration::from_secs(1));
    assert!(cx.debug_bounds("terminal-pane").is_none());
    assert!(numbers(&view, thread, cx).is_empty(), "its shell ended with it");
}

#[gpui::test]
fn deleting_a_thread_ends_the_shells_its_panel_held(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-thread-deleted", cx);
    opened(&view, cx);
    assert_eq!(numbers(&view, thread, cx), [1]);
    press_nav_verb(&view, thread, MenuVerb::Delete, cx);
    assert!(!view.read_with(cx, |view, cx| view.cockpit.read(cx).known_threads().contains(&thread)), "the Thread is gone");
    assert!(numbers(&view, thread, cx).is_empty(), "its shell ended with it");
}

#[gpui::test]
fn a_parked_thread_keeps_its_shells(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-thread-parked", cx);
    opened(&view, cx);
    press_nav_verb(&view, thread, MenuVerb::Park, cx);
    assert!(view.read_with(cx, |view, cx| view.cockpit.read(cx).thread(thread).is_none()), "the Thread is parked");
    assert_eq!(numbers(&view, thread, cx), [1], "its shell runs on");
    assert!(panel_tabs(&view, thread, cx).0.contains(&SurfaceId::Terminal(1)), "and keeps its tab");
}

/// A parked Worker (ADR 0037), off every list of the operator's, is no
/// more gone than any parked Thread.
#[gpui::test]
fn a_parked_worker_keeps_its_shells(cx: &mut TestAppContext) {
    let (mut core, _fake, checkout) = bound_cockpit("terminal-worker-parked", Provider::Claude);
    let worker = core
        .fixture_open_owned(
            Provider::Claude,
            WorkspaceChoice::Main { checkout },
            ferrite_core::ThreadOwner::Task("t-1".into()),
        )
        .unwrap();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1900.), px(900.)));
    tick(cx);
    view.update(cx, |view, cx| view.new_terminal_surface(worker, cx));
    tick(cx);
    assert_eq!(numbers(&view, worker, cx), [1]);
    view.update(cx, |view, cx| view.close_pane(PaneIdentity::Thread(worker), cx));
    tick(cx);
    assert!(view.read_with(cx, |view, cx| view.cockpit.read(cx).thread(worker).is_none()), "the Worker is parked");
    assert_eq!(numbers(&view, worker, cx), [1], "its shell runs on");
    assert!(panel_tabs(&view, worker, cx).0.contains(&SurfaceId::Terminal(1)), "and keeps its tab");
}

/// ⌘W with the keyboard in the shell closes that tab, as it does from the
/// Panel's controls, and never parks the Thread.
#[gpui::test]
fn cmd_w_in_the_shell_closes_its_tab_not_the_thread(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-cmd-w", cx);
    opened(&view, cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    cx.update(|window, cx| window.focus(&shell.focus_handle(cx), cx));
    tick(cx);
    assert!(
        cx.update(|window, cx| view.read(cx).terminal_holds_focus(window, cx)),
        "the shell has the keyboard"
    );
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    assert!(numbers(&view, thread, cx).is_empty(), "⌘W ended the shell's tab");
    assert!(
        view.read_with(cx, |view, cx| view.cockpit.read(cx).thread(thread).is_some() && view.panes.len() == 1),
        "the Thread stays open"
    );
}

/// A shell that cannot start (its folder is gone) leaves a tab that says so
/// and offers Try again, which starts it once the folder is back.
#[gpui::test]
fn a_shell_that_cannot_start_says_so_and_retries(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-fails", cx);
    let checkout = view.read_with(cx, |view, cx| view.thread_path(thread, cx)).unwrap();
    let moved = checkout.with_extension("moved");
    std::fs::rename(&checkout, &moved).unwrap();
    opened(&view, cx);
    assert!(cx.debug_bounds("terminal-failed").is_some(), "the tab says it could not start");
    assert!(cx.debug_bounds("terminal").is_none(), "no grid");
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Terminal(1)));
    std::fs::rename(&moved, &checkout).unwrap();
    let at = cx.debug_bounds("terminal-retry").unwrap();
    cx.simulate_click(at.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("terminal-failed").is_none());
    assert!(cx.debug_bounds("terminal").is_some(), "the retry started the shell");
}

/// Each new terminal is its own tab and shell; ⌘J shows the last one, not
/// another.
#[gpui::test]
fn a_second_terminal_is_a_second_tab_and_cmd_j_shows_the_last(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-tabs", cx);
    opened(&view, cx);
    opened(&view, cx);
    assert_eq!(numbers(&view, thread, cx), [1, 2]);
    assert!(cx.debug_bounds("panel-tab-Terminal-2").is_some());
    view.update(cx, |view, cx| view.activate_surface(thread, &SurfaceId::Overview, cx));
    tick(cx);
    cx.simulate_keystrokes("cmd-j");
    tick(cx);
    assert_eq!(numbers(&view, thread, cx), [1, 2], "no third shell");
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Terminal(2)));
    view.update(cx, |view, cx| view.close_surface(thread, &SurfaceId::Terminal(2), cx));
    tick(cx);
    assert_eq!(numbers(&view, thread, cx), [1]);
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Terminal(1)), "its neighbour");
}

/// What the menu's settings set is the window's: the menu shows it the
/// next time it opens, whichever shell it opens over.
#[gpui::test]
fn a_more_menu_choice_shows_when_the_menu_opens_again(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-more-choice", cx);
    opened(&view, cx);
    let verbs = [
        ferrite_tools::terminal::Verb::ToggleBlink,
        ferrite_tools::terminal::Verb::ToggleCopyOnSelect,
        ferrite_tools::terminal::Verb::Cursor(ferrite_terminal::Cursor::Bar),
        ferrite_tools::terminal::Verb::Scrollback(1_000),
    ];
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            for verb in verbs {
                view.run_menu_verb(MenuTarget::Terminal(thread), MenuVerb::Terminal(verb), window, cx);
            }
        })
    });
    opened(&view, cx);
    view.update(cx, |view, cx| {
        view.open_context_menu(MenuTarget::Terminal(thread), gpui::point(px(1700.), px(60.)), cx)
    });
    let rows = view.read_with(cx, |view, _| {
        view.context_menu()
            .unwrap()
            .rows
            .iter()
            .flatten()
            .skip(4)
            .map(|(item, _)| (item.label.to_string(), item.checked, item.detail.as_ref().map(|d| d.to_string())))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        rows,
        [
            ("Cursor style".into(), false, Some("Bar".into())),
            ("Blink cursor".into(), false, None),
            ("Copy on select".into(), true, None),
            ("Scrollback".into(), false, Some("1,000 lines".into())),
        ]
    );
}

/// ⌘J back to a shell already open hands it the keyboard again.
#[gpui::test]
fn cmd_j_back_to_an_open_shell_gives_it_the_keyboard(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-cmd-j-focus", cx);
    opened(&view, cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    view.update(cx, |view, cx| view.activate_surface(thread, &SurfaceId::Overview, cx));
    let composer = view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).focus_handle(cx));
    cx.update(|window, cx| window.focus(&composer, cx));
    tick(cx);
    let shell_focused = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| shell.focus_handle(cx).is_focused(window))
    };
    assert!(!shell_focused(cx), "the Composer has the keyboard");
    cx.simulate_keystrokes("cmd-j");
    tick(cx);
    tick(cx);
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Terminal(1)));
    assert!(shell_focused(cx), "the shell took the keyboard");
}

/// A shell added from the `+` menu while another holds the keyboard has it
/// before the next key: what is typed after the menu's `t` goes to the new
/// shell, none of it to the Composer.
#[gpui::test]
fn a_shell_added_from_the_plus_menu_takes_the_next_key(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-plus-focus", cx);
    cx.simulate_keystrokes("cmd-j");
    tick(cx);
    tick(cx);
    let plus = cx.debug_bounds("panel-plus").expect("the +");
    cx.simulate_click(plus.center(), gpui::Modifiers::none());
    tick(cx);
    cx.simulate_keystrokes("t");
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Terminal(2)), "t adds a shell");
    cx.simulate_keystrokes("x");
    let typed = view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).text().to_string());
    assert_eq!(typed, "", "the Composer did not take the letter");
    let shell = shown_shell(&view, thread, cx).unwrap();
    assert!(
        cx.update(|window, cx| shell.focus_handle(cx).is_focused(window)),
        "the new shell has the keyboard"
    );
}

/// A menu opened at the window's right edge has no room on its right for
/// a submenu: it opens left of the menu, level with its row, inside the
/// window.
#[gpui::test]
fn a_menu_submenu_opens_left_when_the_right_has_no_room(cx: &mut TestAppContext) {
    let (view, _, cx) = window("terminal-more-submenu", cx);
    opened(&view, cx);
    let grid = cx.debug_bounds("terminal").expect("the grid");
    let edge = gpui::point(grid.right() - px(2.), grid.center().y);
    cx.simulate_mouse_down(edge, gpui::MouseButton::Right, gpui::Modifiers::none());
    tick(cx);
    let parent = cx.debug_bounds("context-menu-row-6").expect("Cursor style");
    cx.simulate_mouse_move(parent.center(), None, gpui::Modifiers::none());
    tick(cx);
    let menu = cx.debug_bounds("context-menu").expect("the menu");
    let side = cx.debug_bounds("context-submenu").expect("the pointer opens it");
    let window = cx.update(|window, _| window.viewport_size());
    assert!(
        side.left() >= px(0.) && side.right() <= window.width && side.bottom() <= window.height,
        "{side:?} inside the window {window:?}"
    );
    assert!(
        (menu.left() - side.right() - px(ferrite_ui::theme::S1)).abs() <= px(1.),
        "{side:?} left of {menu:?}"
    );
    let first = cx.debug_bounds("context-submenu-row-0").unwrap();
    assert!((first.top() - parent.top()).abs() <= px(1.), "{first:?} level with {parent:?}");
}

#[gpui::test]
fn a_selection_offers_attach_and_attaches_as_a_reply_tile(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-attach", cx);
    opened(&view, cx);
    run(&view, thread, b"echo attach-me\r", cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    let until = std::time::Instant::now() + SHELL_LOST_AFTER;
    loop {
        tick(cx);
        shell.update(cx, |shell, cx| shell.select_all(cx));
        // Typed, then answered. Not "\nattach-me": a prompt and command that
        // fill the row exactly run on into the answer's row.
        if shell.read_with(cx, |shell, _| shell.selection().is_some_and(|text| text.matches("attach-me").count() > 1)) {
            break;
        }
        assert!(std::time::Instant::now() < until, "the shell never answered");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // The shell may still be drawing its prompt: select again until the
    // pill, which follows the selection a frame behind, shows.
    for _ in 0..50 {
        tick(cx);
        if cx.debug_bounds("terminal-attach").is_some() {
            break;
        }
        shell.update(cx, |shell, cx| shell.select_all(cx));
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(cx.debug_bounds("terminal-attach").is_some(), "the pill hangs over the selection");
    // The right-click menu: Attach first, then Copy, Paste, Select all,
    // Clear, then the settings.
    let grid = cx.debug_bounds("terminal").unwrap();
    cx.simulate_mouse_down(grid.center(), gpui::MouseButton::Right, gpui::Modifiers::none());
    tick(cx);
    let names = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, _| {
            view.context_menu().map(|menu| {
                menu.rows.iter().flatten().map(|(item, _)| (item.label.to_string(), item.disabled)).collect::<Vec<_>>()
            })
        })
    };
    assert_eq!(
        names(&view, cx).unwrap(),
        [
            ("Attach selection as context".to_string(), false),
            ("Copy".into(), false),
            ("Paste".into(), false),
            ("Select all".into(), false),
            ("Clear terminal".into(), false),
            ("Cursor style".into(), false),
            ("Blink cursor".into(), false),
            ("Copy on select".into(), false),
            ("Scrollback".into(), false),
        ]
    );
    view.update(cx, |view, cx| {
        view.close_popup(cx);
    });
    tick(cx);
    let pill = cx.debug_bounds("terminal-attach").unwrap();
    cx.simulate_click(pill.center(), gpui::Modifiers::none());
    tick(cx);
    let replies = view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).replies().len());
    assert_eq!(replies, 1, "a Reply tile in the tray");
    assert!(shell.read_with(cx, |shell, _| shell.selection().is_none()), "the selection lets go");
}

/// Keys typed in the window reach the shell through the window's own
/// dispatch (the production keymap, the focus the door and a click give),
/// not by calling the terminal: plain letters, Backspace, Enter, and ⌃C.
fn typed_reaches(
    shell: &Entity<ferrite_terminal::TerminalView>,
    needle: &str,
    cx: &mut gpui::VisualTestContext,
) -> bool {
    let until = std::time::Instant::now() + SHELL_LOST_AFTER;
    while std::time::Instant::now() < until {
        tick(cx);
        shell.update(cx, |shell, cx| shell.select_all(cx));
        if shell.read_with(cx, |shell, _| shell.selection().is_some_and(|text| text.contains(needle))) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let screen = shell.read_with(cx, |shell, _| shell.selection());
    eprintln!("{needle:?} never came. On the screen:\n{}", screen.unwrap_or_default());
    false
}

/// Type `word` and give it up with ⌃C. The shell has drawn the word by then,
/// so it is reading: between two lines Windows takes ⌃C from whatever ran
/// last, and leaves the word to begin the next line.
fn given_up(shell: &Entity<ferrite_terminal::TerminalView>, word: &str, cx: &mut gpui::VisualTestContext) {
    let (drawn, last) = word.split_at(word.len() - 1);
    cx.simulate_input(drawn);
    assert!(typed_reaches(shell, drawn, cx), "the shell reads {word:?}");
    // The wait selected it, which a key undoes: ⌃C may be copy too.
    cx.simulate_keystrokes(&format!("{last} ctrl-c"));
}

/// Whether `needle` is on the shell's screen now, without waiting for it.
fn typed_reaches_in(
    shell: &Entity<ferrite_terminal::TerminalView>,
    needle: &str,
    cx: &mut gpui::VisualTestContext,
) -> bool {
    std::thread::sleep(std::time::Duration::from_millis(300));
    shell.update(cx, |shell, cx| shell.select_all(cx));
    shell.read_with(cx, |shell, _| shell.selection().is_some_and(|text| text.contains(needle)))
}

#[gpui::test]
fn keys_typed_after_the_door_opens_reach_the_shell(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-keys", cx);
    opened(&view, cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    tick(cx);
    // The `x` is deleted by Backspace; Enter runs the line.
    cx.simulate_keystrokes("e c h o space k e y 4 x backspace 2 enter");
    assert!(typed_reaches(&shell, "\nkey42", cx), "the typed line ran");
    // ⌃C leaves a half-typed line unrun.
    given_up(&shell, "nope", cx);
    cx.simulate_keystrokes("e c h o space d o n e 7 enter");
    assert!(typed_reaches(&shell, "\ndone7", cx), "the shell took more after ⌃C");
    // ⌘V pastes into the shell, not the Composer; ← then a letter edits the line.
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("pasted9".into())));
    cx.simulate_keystrokes("e c h o space cmd-v enter");
    assert!(typed_reaches(&shell, "\npasted9", cx), "⌘V reached the shell");
    cx.simulate_keystrokes("e c h o space o k 1 x x left backspace enter");
    assert!(typed_reaches(&shell, "\nok1x\n", cx), "arrows and Backspace edit the line");
    assert!(
        view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).is_empty()),
        "none of it went to the Composer"
    );
}

/// Where ctrl-c is also copy (Windows), it is the shell's with nothing
/// selected.
#[gpui::test]
fn ctrl_c_reaches_the_shell_where_it_is_also_copy(cx: &mut TestAppContext) {
    let (view, thread, fake, cx) = window_of("terminal-ctrl-c", cx);
    cx.update(|_, cx| {
        let table = ferrite_ui::keymap::bindings(ferrite_ui::keymap::Platform::Windows);
        let bindings = ferrite_frame::keys::load(table, cx);
        cx.bind_keys(bindings);
    });
    opened(&view, cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    tick(cx);
    cx.simulate_keystrokes("e c h o space k e y 4 enter");
    assert!(typed_reaches(&shell, "\nkey4", cx), "the shell is up");
    // The wait selected what is there.
    let grid = cx.debug_bounds("terminal").unwrap();
    cx.simulate_click(grid.center(), gpui::Modifiers::none());
    assert_eq!(shell.read_with(cx, |shell, _| shell.selection()), None);
    given_up(&shell, "nope", cx);
    cx.simulate_keystrokes("e c h o space d o n e 7 enter");
    assert!(typed_reaches(&shell, "\ndone7", cx), "the half-typed line was left");
    // Words selected in the conversation are not what a shell given the
    // keyboard copies.
    fake.streams.borrow()[0].send(SessionEvent::TextDelta { text: "alpha\n\n".into() }).unwrap();
    tick(cx);
    super::transcript_pointer::drag(&view, cx, (0, 0), (0, 5));
    assert_eq!(cx.update(|window, cx| gpui::base::TextSelection::selected_text(window, cx)).trim_end(), "alpha");
    cx.simulate_keystrokes("cmd-j");
    tick(cx);
    assert_eq!(cx.update(|window, cx| gpui::base::TextSelection::selected_text(window, cx)), "");
    given_up(&shell, "never", cx);
    cx.simulate_keystrokes("e c h o space d o n e 8 enter");
    assert!(typed_reaches(&shell, "\ndone8", cx), "and so was this one");
}

#[gpui::test]
fn a_click_in_the_shell_takes_the_keyboard_back_from_the_composer(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-click-focus", cx);
    opened(&view, cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    // The Composer takes the keyboard.
    let composer = view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).focus_handle(cx));
    cx.update(|window, cx| window.focus(&composer, cx));
    tick(cx);
    let grid = cx.debug_bounds("terminal").unwrap();
    cx.simulate_click(grid.center(), gpui::Modifiers::none());
    tick(cx);
    cx.simulate_keystrokes("e c h o space c l i c k 5 enter");
    assert!(typed_reaches(&shell, "\nclick5", cx), "the click gave the shell the keyboard");
}

fn frame_after(ms: u64, cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(std::time::Duration::from_millis(ms));
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

/// A panel sliding shut over a shell that has the keyboard takes it back:
/// what is typed mid-slide never reaches the shell, and ⌥⌘B opens the panel
/// again at once, with no click first.
#[gpui::test]
fn a_panel_sliding_shut_gives_the_shell_no_keys(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (view, thread, cx) = window("terminal-closing", cx);
    opened(&view, cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    tick(cx);
    cx.simulate_keystrokes("e c h o space b e f o r e 1 enter");
    assert!(typed_reaches(&shell, "\nbefore1", cx), "the shell has the keyboard");

    cx.simulate_keystrokes("cmd-alt-b");
    frame_after(20, cx);
    frame_after(20, cx);
    let width = cx.debug_bounds("panel").expect("still sliding").size.width;
    assert!(width > px(0.) && width < px(ferrite_ui::theme::SIDE_PANEL_DEFAULT_W), "mid-slide: {width:?}");
    cx.simulate_keystrokes("e c h o space m i d 2 enter");
    frame_after(400, cx);
    frame_after(20, cx);
    assert!(cx.debug_bounds("panel").is_none(), "the panel has gone");
    assert!(
        !typed_reaches_in(&shell, "mid2", cx),
        "nothing typed mid-slide reached the shell"
    );

    cx.simulate_keystrokes("cmd-alt-b");
    frame_after(400, cx);
    assert!(cx.debug_bounds("panel").is_some(), "⌥⌘B reopens it without a click");
}

/// An open the Server refused (here: an in-process window has no browser)
/// is never echoed, so it leaves nothing behind that could later turn away
/// an agent's open as stale.
#[gpui::test]
fn an_agents_open_after_a_refused_one_still_shows_the_browser(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (core, _fake, _checkout) = bound_cockpit("terminal-refused-open", Provider::Claude);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1900.), px(900.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    opened(&view, cx);
    view.update(cx, |view, cx| {
        view.browser_action(
            thread,
            ferrite_core::browser::Action::Open { url: "http://user:pw@localhost:5173/".into() },
            cx,
        )
    });
    settle(cx);
    back_to_shell(cx);
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Terminal(1)));

    hear_own_open_echoed(&view, thread, cx);
    assert_eq!(
        panel_tabs(&view, thread, cx).1,
        Some(SurfaceId::Browser),
        "an agent's open after the operator's last click shows the browser"
    );
}

fn cmd_click(cx: &mut gpui::VisualTestContext, row: usize, column: usize) {
    let at = cell(cx, row, column);
    cx.simulate_click(at, gpui::Modifiers::secondary_key());
    settle(cx);
}

/// One click on the shell's own tab, as the operator would make it.
fn back_to_shell(cx: &mut gpui::VisualTestContext) {
    settle(cx);
    let at = cx.debug_bounds("panel-tab-Terminal-1").expect("a tab").center();
    cx.simulate_click(at, gpui::Modifiers::none());
    settle(cx);
}

/// What a Server linked to this window sends back for the open it was asked:
/// the same action, read a frame later than the operator's next click.
fn hear_own_open_echoed(view: &gpui::Entity<CockpitView>, thread: ThreadKey, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| {
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_browser_message(ferrite_core::protocol::ServerMessage::Browser {
            thread: thread.thread(),
            owner: None,
            state: Default::default(),
            action: Some(ferrite_core::browser::Action::Open { url: "http://localhost:5173/app".into() }),
            owned: false,
        }))
    });
    settle(cx);
}

/// What the operator sees once the panel has stopped moving.
fn settle(cx: &mut gpui::VisualTestContext) {
    frame_after(400, cx);
    frame_after(20, cx);
}

/// The point on the grid's row `row`, `column` cells in, as the face lays
/// it out.
fn cell(cx: &mut gpui::VisualTestContext, row: usize, column: usize) -> gpui::Point<gpui::Pixels> {
    let grid = cx.debug_bounds("terminal").expect("the grid");
    gpui::point(
        grid.left() + px(ferrite_ui::theme::S5 + (column as f32 + 0.5) * ferrite_ui::theme::T_SM * ferrite_ui::theme::CODE_ADVANCE),
        grid.top() + px(ferrite_ui::theme::S4 + (row as f32 + 0.5) * ferrite_ui::theme::LH_MD),
    )
}

/// ⌘-click on what the shell printed: a local address and a web address
/// open Ferrite's browser, a relative path with a line opens the editor on
/// that line, resolved against the shell's folder. A plain click opens
/// nothing.
#[gpui::test]
fn cmd_click_opens_what_the_shell_printed(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (core, _fake, checkout) = bound_cockpit("terminal-links", Provider::Claude);
    std::fs::write(checkout.join("src/main.rs"), "one\ntwo\nthree\nfour\n").unwrap();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    view.update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.fixture_browser_accepts()));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1900.), px(900.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    opened(&view, cx);
    // The platform shell: the login shell on Unix, PowerShell on Windows.
    #[cfg(unix)]
    let print = b"printf '\\033[2J\\033[Hhttp://localhost:5173/app\\nhttps://example.com/docs\\nsrc/main.rs:3\\n'\r";
    #[cfg(windows)]
    let print = b"Clear-Host; 'http://localhost:5173/app', 'https://example.com/docs', 'src/main.rs:3'\r";
    run(&view, thread, print, cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    assert!(typed_reaches(&shell, "docs\nsrc/main.rs:3", cx), "the shell printed the three");
    let at = cell(cx, 0, 12);
    cx.simulate_click(at, gpui::Modifiers::none());
    tick(cx);
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Terminal(1)), "a plain click opens nothing");

    cmd_click(cx, 0, 12);
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Browser));

    back_to_shell(cx);
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Terminal(1)), "one click returns to the shell");
    hear_own_open_echoed(&view, thread, cx);
    assert_eq!(
        panel_tabs(&view, thread, cx).1,
        Some(SurfaceId::Terminal(1)),
        "the Server's echo of the window's own open does not take the panel back"
    );
    cmd_click(cx, 1, 12);
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Browser));

    back_to_shell(cx);
    cmd_click(cx, 2, 5);
    assert_eq!(panel_tabs(&view, thread, cx).1, Some(SurfaceId::Files));
    assert!(view.read_with(cx, |view, cx| view.tools.files.read(cx).tab_names(thread)).contains(&("main.rs".to_string(), true)));
    let editor = view.read_with(cx, |view, cx| view.tools.files.read(cx).shown_editor(thread).expect("the editor"));
    let (text, caret) = editor.read_with(cx, |editor, _| (editor.text().to_string(), editor.caret_for_test()));
    assert_eq!(text[..caret].matches('\n').count(), 2, "the caret is on line 3");
}

fn press(selector: &'static str, cx: &mut gpui::VisualTestContext) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"));
    cx.simulate_click(at.center(), gpui::Modifiers::none());
    tick(cx);
}

fn running(
    view: &Entity<CockpitView>,
    thread: ThreadKey,
    cx: &mut gpui::VisualTestContext,
) -> ferrite_tools::terminal::Running {
    view.read_with(cx, |view, cx| {
        view.tools.terminals.read(cx).running(thread, 1, None, cx)
    })
}

/// A × on a shell at its prompt closes it at once. With a program running
/// in it the operator is asked first, as they are on leaving Ferrite:
/// Cancel keeps it, Close ends it.
#[gpui::test]
fn closing_a_terminal_asks_first_only_while_a_program_runs_in_it(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-close-asks", cx);
    let tab = |cx: &mut gpui::VisualTestContext| {
        cx.debug_bounds("panel-tab-Terminal-1").expect("its tab")
    };
    let middle_click = |cx: &mut gpui::VisualTestContext| {
        let at = tab(cx).center();
        cx.simulate_mouse_down(at, gpui::MouseButton::Middle, gpui::Modifiers::none());
        cx.simulate_mouse_up(at, gpui::MouseButton::Middle, gpui::Modifiers::none());
        tick(cx);
    };
    opened(&view, cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    run(&view, thread, b"echo at-its-prompt\r", cx);
    assert!(typed_reaches(&shell, "\nat-its-prompt", cx));
    let (command, program): (&[u8], _) = if cfg!(windows) {
        (b"ping -n 120 127.0.0.1\r", "PING")
    } else {
        (b"sleep 120\r", "sleep")
    };
    run(&view, thread, command, cx);
    let until = std::time::Instant::now() + SHELL_LOST_AFTER;
    while running(&view, thread, cx).programs.is_empty() {
        assert!(
            std::time::Instant::now() < until,
            "the program never started"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        tick(cx);
    }
    let warning = view
        .read_with(cx, |view, cx| view.leaving_warning(cx))
        .expect("leaving stops it");
    assert!(
        warning.eq_ignore_ascii_case(&format!(
            "{program} is still running in a terminal and would stop."
        )),
        "{warning}"
    );

    middle_click(cx);
    assert!(cx.has_pending_prompt(), "closing asks first");
    cx.simulate_prompt_answer("Cancel");
    tick(cx);
    assert_eq!(numbers(&view, thread, cx), [1], "Cancel keeps it");

    middle_click(cx);
    cx.simulate_prompt_answer("Close");
    tick(cx);
    assert!(numbers(&view, thread, cx).is_empty(), "Close ends it");

    opened(&view, cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    run(&view, thread, b"echo at-its-prompt\r", cx);
    assert!(typed_reaches(&shell, "\nat-its-prompt", cx));
    middle_click(cx);
    assert!(!cx.has_pending_prompt(), "nothing to stop, nothing asked");
    assert!(numbers(&view, thread, cx).is_empty());
}

/// The row's Split adds a shell to the tab, which takes the keyboard, and
/// ⌘W then closes that shell alone; the next ⌘W closes the tab.
#[gpui::test]
fn a_split_shell_takes_the_keyboard_and_closes_alone(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-split", cx);
    opened(&view, cx);
    let first = shown_shell(&view, thread, cx).unwrap();
    press("terminal-split-right", cx);
    tick(cx);
    let second = shown_shell(&view, thread, cx).unwrap();
    assert_ne!(first, second);
    let focused = |shell: &Entity<ferrite_terminal::TerminalView>,
                   cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| shell.focus_handle(cx).is_focused(window))
    };
    assert!(focused(&second, cx), "the new shell has the keyboard");
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    tick(cx);
    assert_eq!(
        shown_shell(&view, thread, cx),
        Some(first.clone()),
        "the split closed, the tab stays"
    );
    assert!(focused(&first, cx), "and its neighbour has the keyboard");

    // The same from its find field.
    press("terminal-split-right", cx);
    tick(cx);
    cx.simulate_keystrokes("cmd-f");
    tick(cx);
    assert!(cx.debug_bounds("find-bar").is_some());
    assert!(!focused(&first, cx));
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    tick(cx);
    assert_eq!(shown_shell(&view, thread, cx), Some(first.clone()));
    assert!(focused(&first, cx), "its neighbour has the keyboard");
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    assert!(numbers(&view, thread, cx).is_empty());
}

/// ⌘F in the shell finds over all its scrollback, from the newest match
/// up, and escape gives the shell the keyboard back.
#[gpui::test]
fn cmd_f_in_the_shell_finds_over_its_scrollback(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-find", cx);
    opened(&view, cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    let print: &[u8] = if cfg!(windows) {
        b"echo need1e; 1..200; echo 'need1e all-out'\r"
    } else {
        b"echo need1e; seq 200; echo 'need1e all-out'\r"
    };
    run(&view, thread, print, cx);
    assert!(typed_reaches(&shell, "\nneed1e all-out", cx));
    shell.update(cx, |shell, cx| shell.select_all(cx));
    let matches = shell
        .read_with(cx, |shell, _| shell.selection())
        .unwrap()
        .matches("need1e")
        .count();
    cx.simulate_keystrokes("cmd-f");
    tick(cx);
    assert!(
        cx.debug_bounds("find-bar").is_some(),
        "the bar over the shell"
    );
    for letter in "NEED1E".chars() {
        cx.simulate_keystrokes(&letter.to_lowercase().to_string());
    }
    tick(cx);
    let count = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, _| window.debug_text("find-count"))
            .map(|text| text.join(""))
    };
    assert_eq!(
        count(cx).as_deref(),
        Some(format!("{matches} of {matches}").as_str()),
        "from the newest"
    );
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(
        count(cx).as_deref(),
        Some(format!("{} of {matches}", matches - 1).as_str()),
        "up from it"
    );
    // Its buttons are the bar's wherever the keyboard is.
    press("composer-block", cx);
    press("find-next", cx);
    assert_eq!(
        count(cx).as_deref(),
        Some(format!("{matches} of {matches}").as_str()),
        "down again"
    );
    press("composer-block", cx);
    press("find-close", cx);
    assert!(cx.debug_bounds("find-bar").is_none());
    assert!(cx.update(|window, cx| shell.focus_handle(cx).is_focused(window)));
    cx.simulate_keystrokes("cmd-f");
    tick(cx);
    assert!(cx.debug_bounds("find-bar").is_some());
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(cx.debug_bounds("find-bar").is_none());
    assert!(cx.update(|window, cx| shell.focus_handle(cx).is_focused(window)));
}

/// Something opened over a Thread takes the keyboard from the shell in its
/// Panel, so Escape closes it, and gives it back.
#[gpui::test]
fn what_opens_over_the_shell_takes_its_keyboard_and_gives_it_back(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("terminal-covered", cx);
    opened(&view, cx);
    let shell = shown_shell(&view, thread, cx).unwrap();
    cx.update(|window, cx| window.focus(&shell.focus_handle(cx), cx));
    tick(cx);
    let held = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| shell.focus_handle(cx).is_focused(window));
    let covered = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |view, cx| view.thread_covered(cx));
    assert!(held(cx), "the shell has the keyboard");
    for over in ["cmd-,", "cmd-shift-u", "cmd-k", "cmd-/"] {
        cx.simulate_keystrokes(over);
        tick(cx);
        assert!(covered(cx), "{over} covers the Thread");
        assert!(!held(cx), "{over}: the shell keeps the keyboard");
        cx.simulate_keystrokes("escape");
        tick(cx);
        tick(cx);
        assert!(!covered(cx), "{over}: Escape closes it");
        assert!(held(cx), "{over}: the shell has the keyboard back");
    }
    // One gives way to the next, from the palette's list, or stands under
    // or over it, by its key.
    for (first, next, closes) in [
        ("cmd-k", "cmd-,", 2),
        ("cmd-k", "cmd-shift-u", 2),
        ("cmd-k", "S e t t i n g s enter", 1),
        ("cmd-k", "N e w space p r o j e c t enter", 1),
        ("cmd-,", "cmd-k", 2),
        ("cmd-shift-u", "cmd-k", 2),
        ("cmd-shift-u", "cmd-,", 2),
    ] {
        cx.simulate_keystrokes(first);
        tick(cx);
        cx.simulate_keystrokes(next);
        tick(cx);
        for _ in 0..closes {
            assert!(covered(cx) && !held(cx), "{first}, {next}: the shell is covered");
            cx.simulate_keystrokes("escape");
            tick(cx);
            tick(cx);
        }
        assert!(!covered(cx), "{first}, {next}: closed");
        assert!(held(cx), "{first}, {next}: the shell has the keyboard back");
    }
}

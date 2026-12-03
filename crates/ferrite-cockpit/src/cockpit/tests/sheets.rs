//! The one sheet host (ADR 0042): Settings, the Project card, the
//! `Background work` dialog and the Factory's New task sheet.
#[allow(unused_imports)]
use super::*;

fn up(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> (bool, bool) {
    view.read_with(cx, |view, cx| (view.settings_open(cx), view.project_card(cx).is_some()))
}

/// Closing Settings, by any way out, drops the connection being edited
/// at the close, though the view lives on through the sheet's fade.
#[gpui::test]
fn closing_settings_drops_the_connection_editor(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("sheets-connection-editor", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    let editing = |cx: &mut gpui::VisualTestContext| {
        view.update(cx, |view, cx| {
            if !view.settings_open(cx) {
                view.toggle_settings(cx);
            }
        });
        tick(cx);
        let connections = connections_view(&view, cx);
        let dir = view.read_with(cx, |view, _| view.prefs.dir.clone());
        connections.update_in(cx, |connections, window, cx| connections.edit(None, &dir, window, cx));
        tick(cx);
        assert!(connections.read_with(cx, |connections, _| connections.editing()));
        connections
    };
    let dropped = |connections: &Entity<ferrite_settings::connections::ConnectionsView>,
                   cx: &mut gpui::VisualTestContext,
                   how: &str| {
        view.read_with(cx, |view, cx| {
            assert!(!view.settings_open(cx), "{how} closes Settings");
            assert!(!connections.read(cx).editing(), "{how} drops the editor");
        });
    };

    let connections = editing(cx);
    view.update(cx, |view, cx| view.toggle_settings(cx));
    tick(cx);
    dropped(&connections, cx, "cmd-,");

    let connections = editing(cx);
    view.update(cx, |view, cx| {
        view.sheets.update(cx, |_, cx| cx.emit(crate::cockpit::sheets::Dismissed))
    });
    tick(cx);
    dropped(&connections, cx, "the veil");

    let connections = editing(cx);
    view.update(cx, |view, cx| view.open_project_creator(cx));
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.project_card(cx).is_some());
        assert!(!connections.read(cx).editing(), "the card drops the editor");
    });
}

fn dialog_up(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> bool {
    view.read_with(cx, |view, cx| view.background_dialog(cx).is_some())
}

fn open_dialog(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| {
        let thread = view.focused_thread(cx).unwrap();
        view.open_background_dialog(thread, cx)
    });
    tick(cx);
    assert!(dialog_up(view, cx), "the dialog is up");
}

/// While the dialog is up the keyboard is its, not the Composer's under the
/// veil.
#[gpui::test]
fn the_background_work_dialog_holds_the_keyboard(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("sheets-background-dialog-focus", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    open_dialog(&view, cx);
    let held = cx.update(|window, cx| {
        let dialog = view.read(cx).background_dialog(cx).unwrap();
        dialog.read(cx).focus.contains_focused(window, cx)
    });
    assert!(held);
}

/// Parking the dialog's Thread closes the dialog: nothing is left to show.
#[gpui::test]
fn the_background_work_dialog_closes_with_its_thread(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("sheets-background-dialog-park", 2);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    open_dialog(&view, cx);
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    assert!(!dialog_up(&view, cx));
}

/// A Project removed from under its card closes the card: nothing is left
/// to edit.
#[gpui::test]
fn the_project_card_closes_with_its_project(cx: &mut TestAppContext) {
    let (mut core, _fake) = cockpit("sheets-project-card-removed", 1);
    let project = core
        .register_project(core.first_machine(), &repo_in(&scratch("sheets-project-card-removed-repo")))
        .now().unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    view.update(cx, |view, cx| view.open_project_editor(project, cx));
    tick(cx);
    assert_eq!(up(&view, cx), (false, true), "the card is up");
    view.update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.remove_project(project).now().unwrap()));
    tick(cx);
    assert_eq!(up(&view, cx), (false, false), "the card closes with its Project");
}

/// A window on a Project's Factory board, its Factory live in memory.
pub(super) fn factory_window<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
) -> (Entity<CockpitView>, &'a mut gpui::VisualTestContext) {
    let (mut core, _fake) = cockpit(name, 1);
    let project = core.project_of(core.threads()[0]).unwrap();
    core.fixture_live_factory();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    view.update(cx, |view, cx| view.open_factory(project, cx));
    tick(cx);
    (view, cx)
}

pub(super) fn new_task_up(cx: &mut gpui::VisualTestContext) -> bool {
    cx.debug_bounds("new-task-card").is_some()
}

/// What the New task sheet holds, as typed: its instructions and its PR.
fn new_task_typed(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<(String, String)> {
    view.read_with(cx, |view, cx| Some(view.new_task(cx)?.read(cx).typed(cx)))
}

pub(super) fn press(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, gpui::Modifiers::none());
    tick(cx);
}

/// Tab leaves the keyboard in the field that holds it.
#[gpui::test]
fn tab_leaves_the_keyboard_in_its_new_task_field(cx: &mut TestAppContext) {
    let (view, cx) = factory_window(cx, "sheets-new-task-tab");
    view.update(cx, |view, cx| view.open_new_task(cx));
    tick(cx);
    cx.simulate_input("a");
    cx.simulate_keystrokes("tab");
    tick(cx);
    assert!(cx.debug_bounds("new-task-instructions-focused").is_some());
    cx.simulate_input("b");
    press(cx, "new-task-pr");
    cx.simulate_input("c");
    cx.simulate_keystrokes("tab");
    tick(cx);
    assert!(cx.debug_bounds("new-task-pr-focused").is_some());
    cx.simulate_input("d");
    tick(cx);
    assert_eq!(new_task_typed(&view, cx), Some(("ab".into(), "cd".into())));
}

fn new_task_error(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, cx| {
        view.new_task(cx)?.read(cx).error().map(ToString::to_string)
    })
}

/// What was typed, the PR and the process chosen are there again after a
/// close and a reopen, with no refusal, the keyboard back on the
/// instructions, and the same request, so Start is still the same Task.
#[gpui::test]
fn the_new_task_sheet_keeps_what_was_typed_across_a_close(cx: &mut TestAppContext) {
    let (view, cx) = factory_window(cx, "sheets-new-task-keeps");
    view.update(cx, |view, cx| {
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_record_tasks());
        view.open_new_task(cx);
    });
    tick(cx);
    cx.simulate_input("Fix the flake ");
    press(cx, "new-task-pr");
    cx.simulate_input("acme/widgets#7");
    view.update(cx, |view, cx| view.apply_pick(crate::cockpit::workflows::Pick::Process(Some("w-1".into())), cx));
    view.update(cx, |view, cx| view.start_new_task(cx));
    tick(cx);
    assert!(new_task_error(&view, cx).is_some(), "the fixture's answer is a refusal");
    press(cx, "new-task-close");
    assert!(!new_task_up(cx), "the close button closes it");

    view.update(cx, |view, cx| view.open_new_task(cx));
    tick(cx);
    assert!(new_task_up(cx));
    assert_eq!(
        new_task_typed(&view, cx),
        Some(("Fix the flake ".into(), "acme/widgets#7".into())),
        "as typed"
    );
    assert_eq!(new_task_error(&view, cx), None, "the refusal does not come back");
    assert!(cx.debug_bounds("new-task-instructions-focused").is_some());
    view.update(cx, |view, cx| view.start_new_task(cx));
    tick(cx);
    let asks = view.read_with(cx, |view, cx| view.cockpit.read(cx).fixture_task_asks().to_vec());
    match asks.as_slice() {
        [ferrite_core::protocol::TaskAction::Start { request: first, workflow: w1, .. }, ferrite_core::protocol::TaskAction::Start { request: second, workflow: w2, .. }] => {
            assert_eq!(first, second, "one request across the close");
            assert_eq!(w1.as_deref(), Some("w-1"));
            assert_eq!(w2.as_deref(), Some("w-1"), "the process chosen stays");
        }
        other => panic!("two starts: {other:?}"),
    }
}

/// Start with no instructions is refused on the sheet, which stays up.
#[gpui::test]
fn the_new_task_sheet_refuses_a_start_with_no_instructions(cx: &mut TestAppContext) {
    let (view, cx) = factory_window(cx, "sheets-new-task-refused");
    view.update(cx, |view, cx| view.open_new_task(cx));
    tick(cx);
    press(cx, "new-task-start");
    assert!(new_task_up(cx));
    assert_eq!(new_task_error(&view, cx).as_deref(), Some("Say what the task is."));
}

/// A Task started closes the sheet, opens the Task's panel, and leaves
/// nothing typed for the next New task.
#[gpui::test]
fn a_task_started_closes_the_new_task_sheet_and_spends_its_words(cx: &mut TestAppContext) {
    let (view, cx) = factory_window(cx, "sheets-new-task-started");
    view.update(cx, |view, cx| {
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_start_tasks());
        view.open_new_task(cx);
    });
    tick(cx);
    cx.simulate_input("Write the notes");
    press(cx, "new-task-start");
    assert_eq!(new_task_error(&view, cx), None);
    assert!(!new_task_up(cx), "Start closes it");
    assert_eq!(
        view.read_with(cx, |view, cx| view.factory().unwrap().read(cx).open().cloned()).as_deref(),
        Some("started-1"),
        "on the Task's panel"
    );
    view.update(cx, |view, cx| view.open_new_task(cx));
    tick(cx);
    assert_eq!(new_task_typed(&view, cx), Some((String::new(), String::new())));
}

/// Leaving the Factory takes the sheet, and what was typed in it, with it.
#[gpui::test]
fn leaving_the_factory_takes_the_new_task_sheet_and_its_words(cx: &mut TestAppContext) {
    let (view, cx) = factory_window(cx, "sheets-new-task-leave");
    let project = view.read_with(cx, |view, _| view.factory_project().unwrap());
    view.update(cx, |view, cx| view.open_new_task(cx));
    tick(cx);
    cx.simulate_input("Gone");
    tick(cx);
    view.update(cx, |view, cx| {
        let thread = view.focused_thread(cx).unwrap();
        view.focus_thread(thread, cx)
    });
    tick(cx);
    assert!(view.read_with(cx, |view, _| view.factory().is_none()), "the Factory left");
    assert!(!new_task_up(cx), "and the sheet with it");
    assert!(view.read_with(cx, |view, cx| view.new_task(cx).is_none()), "closed, not only undrawn");
    view.update(cx, |view, cx| {
        view.open_factory(project, cx);
        view.open_new_task(cx);
    });
    tick(cx);
    assert_eq!(new_task_typed(&view, cx), Some((String::new(), String::new())));
}

/// A sheet as the operator meets it: how it is put up, the card it draws,
/// its own buttons that close it, a menu it opens over itself, and what a
/// test types into it to see kept.
#[derive(Clone, Copy)]
struct Kind {
    name: &'static str,
    open: fn(&Entity<CockpitView>, &mut gpui::VisualTestContext),
    card: &'static str,
    closes: &'static [&'static str],
    menu: Option<&'static str>,
    typed: Option<fn(&Entity<CockpitView>, &mut gpui::VisualTestContext) -> String>,
}

const SETTINGS: Kind = Kind {
    name: "Settings",
    open: |_, cx| {
        cx.simulate_keystrokes("cmd-,");
        tick(cx);
    },
    card: "settings-card",
    closes: &[],
    menu: None,
    typed: None,
};

const PROJECT_CARD: Kind = Kind {
    name: "the Project card",
    open: |view, cx| {
        view.update(cx, |view, cx| view.open_project_creator(cx));
        tick(cx);
    },
    card: "project-editor-card",
    closes: &["project-editor-close"],
    menu: None,
    typed: None,
};

const BACKGROUND_DIALOG: Kind = Kind {
    name: "the Background work dialog",
    open: |view, cx| {
        view.update(cx, |view, cx| {
            let thread = view.focused_thread(cx).unwrap();
            view.open_background_dialog(thread, cx)
        });
        tick(cx);
    },
    card: "background-dialog",
    closes: &["background-dialog-close"],
    menu: None,
    typed: None,
};

const NEW_TASK: Kind = Kind {
    name: "the New task sheet",
    open: |view, cx| {
        view.update(cx, |view, cx| view.open_new_task(cx));
        tick(cx);
    },
    card: "new-task-card",
    closes: &["new-task-close"],
    menu: Some("new-task-process"),
    typed: Some(|view, cx| new_task_typed(view, cx).unwrap_or_default().0),
};

const REWORK: Kind = Kind {
    name: "the Rework sheet",
    open: |view, cx| {
        view.update(cx, |view, cx| view.open_direct_sheet(DirectSheet::Rework, cx));
        tick(cx);
    },
    card: "rework-sheet",
    closes: &["direct-close", "direct-cancel"],
    menu: Some("rework-to"),
    typed: Some(direct_typed),
};

const REDIRECT: Kind = Kind {
    name: "the Direct this task sheet",
    open: |view, cx| {
        view.update(cx, |view, cx| view.open_direct_sheet(DirectSheet::Redirect, cx));
        tick(cx);
    },
    card: "redirect-sheet",
    closes: &["direct-close", "direct-cancel"],
    menu: None,
    typed: None,
};

use ferrite_factory::direct::DirectSheet;

/// What the Task sheet up holds in its field, as typed.
fn direct_typed(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> String {
    view.read_with(cx, |view, cx| {
        view.direct_sheet(cx)
            .map(|sheet| sheet.read(cx).typed(cx))
            .unwrap_or_default()
    })
}

fn sheet_up(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> bool {
    view.read_with(cx, |view, cx| view.sheet_up(cx))
}

/// A window every sheet can come up in: a Factory whose Task waits on the
/// operator's approval, its panel open, so its Rework and Direct this task
/// sheets can be put up as well as the window's own.
fn every_sheet_window<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
) -> (Entity<CockpitView>, &'a mut gpui::VisualTestContext) {
    super::direction::panel(
        cx,
        name,
        ferrite_core::factory_board::Status::Approval,
        serde_json::json!({ "result": "Checks pass" }),
    )
}

/// Escape, each of a sheet's own close buttons and a press on the veil
/// each close every sheet. Settings has no close button (the prototype's
/// sheet has no head). A menu a sheet opened closes before the sheet does.
#[gpui::test]
fn escape_the_close_buttons_and_the_veil_each_close_every_sheet(cx: &mut TestAppContext) {
    let (view, cx) = every_sheet_window(cx, "sheets-close");
    let veil = gpui::point(px(20.), px(780.));
    for kind in [SETTINGS, PROJECT_CARD, BACKGROUND_DIALOG, NEW_TASK, REWORK, REDIRECT] {
        let name = kind.name;
        let open = |cx: &mut gpui::VisualTestContext| {
            (kind.open)(&view, cx);
            assert!(cx.debug_bounds(kind.card).is_some(), "{name}: its card is drawn");
        };

        open(cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!sheet_up(&view, cx), "{name}: escape closes it");

        for button in kind.closes.iter().copied() {
            open(cx);
            press(cx, button);
            assert!(!sheet_up(&view, cx), "{name}: {button} closes it");
        }
        open(cx);
        if kind.closes.is_empty() {
            assert!(cx.debug_bounds("settings-close").is_none(), "{name} has no close button");
        }
        cx.simulate_click(veil, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(!sheet_up(&view, cx), "{name}: a press on the veil closes it");

        if let Some(menu) = kind.menu {
            open(cx);
            press(cx, menu);
            assert!(cx.debug_bounds("context-menu").is_some(), "{name}: {menu} opens its menu");
            cx.simulate_keystrokes("escape");
            tick(cx);
            assert!(cx.debug_bounds("context-menu").is_none(), "{name}: escape closes the menu first");
            assert!(cx.debug_bounds(kind.card).is_some(), "{name}: and leaves the sheet up");
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert!(!sheet_up(&view, cx), "{name}: the next escape closes it");
        }
    }
}

/// A sheet put up over another replaces it at once, with no exit: only the
/// new card is drawn. What was typed in the one replaced is there again at
/// its next opening.
#[gpui::test]
fn a_sheet_put_up_over_another_replaces_it(cx: &mut TestAppContext) {
    let (view, cx) = every_sheet_window(cx, "sheets-replace");
    for (under, over) in [
        (SETTINGS, PROJECT_CARD),
        (PROJECT_CARD, SETTINGS),
        (BACKGROUND_DIALOG, SETTINGS),
        (SETTINGS, BACKGROUND_DIALOG),
        (BACKGROUND_DIALOG, PROJECT_CARD),
        (PROJECT_CARD, BACKGROUND_DIALOG),
        (NEW_TASK, SETTINGS),
        (SETTINGS, NEW_TASK),
        (REWORK, SETTINGS),
        (SETTINGS, REWORK),
        (REWORK, NEW_TASK),
        (NEW_TASK, REWORK),
    ] {
        let pair = format!("{} over {}", over.name, under.name);
        (under.open)(&view, cx);
        let typed = under.typed.map(|typed| {
            cx.simulate_input(" kept");
            tick(cx);
            let words = typed(&view, cx);
            assert!(words.ends_with(" kept"), "{pair}: typed into {}", under.name);
            words
        });
        (over.open)(&view, cx);
        assert!(cx.debug_bounds(over.card).is_some(), "{pair}: its card is drawn");
        assert!(cx.debug_bounds(under.card).is_none(), "{pair}: with no exit for the one under");

        if let (Some(words), Some(read)) = (typed, under.typed) {
            (under.open)(&view, cx);
            assert!(cx.debug_bounds(over.card).is_none(), "{pair}: and back");
            assert_eq!(read(&view, cx), words, "{pair}: {} keeps what was typed", under.name);
        }
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!sheet_up(&view, cx), "{pair}: closed for the next pair");
    }
}

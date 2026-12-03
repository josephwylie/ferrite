//! A button that opens a menu, pressed by the pointer as the operator
//! does: its menu hangs under it, a second press shuts it, no tooltip is
//! drawn over it, and Escape gives the keyboard back to what had it.
use super::operator::{Operator, COMPOSER};
use super::*;

/// Which of the button's edges the menu's own lines up with.
#[derive(Clone, Copy, Debug)]
enum Edge {
    Left,
    Right,
}

struct Door {
    button: String,
    rows: Vec<String>,
    edge: Edge,
}

fn labels(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|row| row.to_string()).collect()
}

/// The open menu's rows, top to bottom, by their words; `None` while no
/// menu is drawn.
fn menu_rows(op: &mut Operator) -> Option<Vec<String>> {
    if !op.shows("context-menu") {
        return None;
    }
    let prefix = "context-menu-row-";
    let mut rows: Vec<(usize, String)> = op
        .all(prefix)
        .into_iter()
        .filter_map(|id| id[prefix.len()..].parse().ok().map(|at: usize| (at, id)))
        .collect();
    rows.sort();
    Some(rows.into_iter().map(|(_, id)| op.text(&id)[0].clone()).collect())
}

/// Whether the drawn `rows` are `labels`, a row cut short with an ellipsis
/// where its words outrun the menu's width.
fn reads_as(rows: &[String], labels: &[String]) -> bool {
    rows.len() == labels.len()
        && rows.iter().zip(labels).all(|(row, label)| {
            row == label || row.strip_suffix('…').is_some_and(|cut| label.starts_with(cut))
        })
}

/// Every rule a menu button owns, on `door`. `show` brings the button up
/// where it only stands under the pointer. Each fault found is listed,
/// rather than the first one stopping the rest.
fn faults(op: &mut Operator, door: Door, show: impl Fn(&mut Operator)) -> Vec<String> {
    let name = door.button.clone();
    let button = door.button.as_str();
    let mut faults = Vec::new();

    op.click(COMPOSER);
    show(op);
    op.rest_on(button);
    if !op.shows("tooltip") {
        faults.push("no tooltip at rest with its menu shut".to_string());
    }
    show(op);
    op.click(button);
    let rows = menu_rows(op).unwrap_or_else(|| panic!("{name}: a press opens its menu"));
    assert!(reads_as(&rows, &door.rows), "{name}: its rows: {rows:?}");

    let gap = op.gap_below("context-menu", button);
    if !(0. ..=ferrite_ui::theme::S3 + 1.).contains(&gap) {
        faults.push(format!("not under its button: {gap}px below it"));
    }
    let (left, right) = op.edge_offsets("context-menu", button);
    let off = match door.edge {
        Edge::Left => left,
        Edge::Right => right,
    };
    if off.abs() > 1. {
        faults.push(format!("its {:?} edge is not on the button's: {off}px off", door.edge));
    }

    op.rest_on(button);
    if op.shows("tooltip") {
        faults.push("a tooltip is drawn while its menu is up".to_string());
    }

    op.press("escape");
    assert_eq!(menu_rows(op), None, "{name}: Escape closes it");
    let before = op.draft();
    op.type_text("z");
    if op.draft() != format!("{before}z") {
        faults.push("after Escape, typing does not reach the Composer that had the keyboard".to_string());
    }

    show(op);
    op.click(button);
    assert!(menu_rows(op).is_some_and(|rows| reads_as(&rows, &door.rows)), "{name}: it opens again");
    show(op);
    op.click(button);
    if menu_rows(op).is_some() {
        faults.push("a second press on it does not shut its menu".to_string());
    }
    faults.into_iter().map(|fault| format!("{name}: {fault}")).collect()
}

fn no_faults(faults: Vec<String>) {
    assert!(faults.is_empty(), "{faults:#?}");
}

/// A window `width` wide, the panel turned off with its chord.
fn without_panel(core: Cockpit, fake: &Fake, width: f32, height: f32, cx: &mut TestAppContext) -> Operator {
    let mut op = Operator::open(cx, core, fake);
    op.resize(width, height);
    op.press("cmd-alt-b");
    op
}

#[gpui::test]
fn the_navs_filter_button_owns_its_menu(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("menu-button-nav-filter", 3);
    let mut op = without_panel(core, &fake, 1400., 900., cx);
    let door = Door {
        button: "nav-filter".into(),
        rows: labels(&["All projects", "ferrite-cockpit"]),
        edge: Edge::Right,
    };
    no_faults(faults(&mut op, door, |_| {}));
}

#[gpui::test]
fn the_view_titles_menu_button_owns_its_menu(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("menu-button-view-title", 1);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1400., 900.);
    let door = Door {
        button: "view-title".into(),
        rows: labels(&[
            "Open in",
            "Pin",
            "Rename",
            "New thread in this project",
            "Copy path",
            "Copy thread link",
            "Refresh PR status",
            "Snooze",
            "Park thread",
            "Delete thread",
        ]),
        edge: Edge::Left,
    };
    no_faults(faults(&mut op, door, |op| op.rest_on("view-title")));
}

#[gpui::test]
fn the_files_more_door_owns_its_menu(cx: &mut TestAppContext) {
    let (core, fake, _checkout) = bound_cockpit("menu-button-files-more", Provider::Claude);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    op.press("cmd-shift-f");
    let door = Door {
        button: "files-more".into(),
        rows: labels(&["Show file tree", "Preview tabs", "Auto save", "Word wrap", "Tab size"]),
        edge: Edge::Right,
    };
    no_faults(faults(&mut op, door, |_| {}));
}

#[gpui::test]
fn a_nav_cards_snooze_button_owns_its_menu(cx: &mut TestAppContext) {
    use ferrite_core::snooze::Preset;
    let (core, fake) = cockpit("menu-button-snooze", 2);
    let mut threads = core.threads();
    threads.sort();
    let mut op = without_panel(core, &fake, 1000., 700., cx);
    let thread = threads[0].thread().get();
    // The rows follow the clock: "Today at 6 pm" is offered only before then.
    let mut rows: Vec<String> = Preset::available(ferrite_core::clock::system_time())
        .into_iter()
        .map(|(preset, _)| preset.label().to_string())
        .collect();
    rows.push("Custom…".into());
    let door = Door {
        button: format!("nav-snooze-{thread}"),
        rows,
        edge: Edge::Left,
    };
    let show = move |op: &mut Operator| {
        if !op.shows(&format!("nav-snooze-{thread}")) {
            op.rest_on(&format!("nav-thread-{thread}"));
        }
    };
    no_faults(faults(&mut op, door, show));
}

#[gpui::test]
fn the_panels_plus_owns_its_menu(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("menu-button-panel-plus", 1);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    let door = Door {
        button: "panel-plus".into(),
        rows: labels(&["Browser", "Terminal", "Files", "Changes", "Pull request", "Side chat", "Background", "Overview"]),
        edge: Edge::Left,
    };
    no_faults(faults(&mut op, door, |_| {}));
}

/// The test below reaches inside the window: its PR is put there through
/// the window's fixture seam, which no operator act reaches (see it).
mod inside {
    use super::*;

    fn focus_composer(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
        view.update_in(cx, |view, window, cx| {
            let composer = view.panes[0].read(cx).composer.focus_handle(cx);
            window.focus(&composer, cx);
        });
        tick(cx);
    }

    fn rest_on(cx: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>) {
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.simulate_mouse_move(at + gpui::point(px(1.), px(0.)), None, gpui::Modifiers::none());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }

    fn menu_up(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<MenuTarget> {
        view.read_with(cx, |view, _| view.context_menu().map(|menu| menu.target))
    }

    /// `super::faults`, on a window held by its view.
    fn faults(
        view: &Entity<CockpitView>,
        door: Door,
        target: MenuTarget,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<String> {
        let name = door.button.clone();
        let mut faults = Vec::new();
        let button = |cx: &mut gpui::VisualTestContext| {
            debug_bounds(cx, door.button.clone()).unwrap_or_else(|| panic!("{name} stands"))
        };

        focus_composer(view, cx);
        let at = button(cx);
        rest_on(cx, at.center());
        if cx.debug_bounds("tooltip").is_none() {
            faults.push("no tooltip at rest with its menu shut".to_string());
        }
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        tick(cx);
        let rows = view.read_with(cx, |view, _| {
            view.context_menu().map(|menu| {
                menu.rows.iter().flatten().map(|(item, _)| item.label.to_string()).collect::<Vec<_>>()
            })
        });
        assert_eq!(menu_up(view, cx), Some(target), "{name}: a press opens its menu");
        assert_eq!(rows.unwrap(), door.rows, "{name}: its rows");

        let menu = cx.debug_bounds("context-menu").expect("the menu is drawn");
        let gap = menu.top() - at.bottom();
        if gap < px(0.) || gap > px(ferrite_ui::theme::S3 + 1.) {
            faults.push(format!("not under its button: menu {menu:?}, button {at:?}"));
        }
        let (edge, button_edge) = match door.edge {
            Edge::Left => (menu.left(), at.left()),
            Edge::Right => (menu.right(), at.right()),
        };
        if (edge - button_edge).abs() > px(1.) {
            faults.push(format!("its {:?} edge is not on the button's: menu {menu:?}, button {at:?}", door.edge));
        }

        rest_on(cx, at.center());
        if cx.debug_bounds("tooltip").is_some() {
            faults.push("a tooltip is drawn while its menu is up".to_string());
        }

        cx.simulate_keystrokes("escape");
        tick(cx);
        assert_eq!(menu_up(view, cx), None, "{name}: Escape closes it");
        let before = composer_text(view, cx);
        cx.simulate_input("z");
        tick(cx);
        if composer_text(view, cx) != format!("{before}z") {
            faults.push("after Escape, typing does not reach the Composer that had the keyboard".to_string());
        }

        let at = button(cx);
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        tick(cx);
        assert_eq!(menu_up(view, cx), Some(target), "{name}: it opens again");
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        tick(cx);
        if menu_up(view, cx).is_some() {
            faults.push("a second press on it does not shut its menu".to_string());
        }
        faults.into_iter().map(|fault| format!("{name}: {fault}")).collect()
    }

    /// Inside: the PR is installed by `pr::with_pr`'s fixture seam, and its
    /// rows follow that PR's state as the PR reader holds it.
    #[gpui::test]
    fn the_prs_more_owns_its_menu(cx: &mut TestAppContext) {
        use ferrite_core::pull_request::PrTarget;
        let (view, thread, _fake, cx) =
            super::super::pr::with_pr("menu-button-pr-more", ferrite_core::protocol::WirePrState::Open, cx);
        view.update(cx, |view, cx| view.open_pr_surface(thread, cx));
        tick(cx);
        let target = MenuTarget::PrMore(PrTarget::thread(thread, 48));
        let door = Door {
            button: "pr-more".into(),
            rows: view.read_with(cx, |view, cx| {
                view.context_rows(target, cx).into_iter().flatten().map(|(item, _)| item.label.to_string()).collect()
            }),
            edge: Edge::Right,
        };
        no_faults(faults(&view, door, target, cx));
    }
}

//! `FilesView` in a window of its own: what it draws, what it asks of the
//! window, how it answers the window's calls, and its editors writing to
//! disk. The window's part (making a Thread's Files, the Panel's row, the
//! menus, an image's lightbox) is the Cockpit's to test.

use std::time::Duration;

use ferrite_ui::testing::{click, fill, mount, record, shows};
use gpui::prelude::*;
use gpui::{
    div, px, size, Bounds, DummyKeyboardMapper, KeyBinding, KeyBindingContextPredicate, Modifiers,
    TestAppContext, VisualTestContext,
};

use super::save::SaveState;
use super::tree::Status;
use super::*;
use crate::changes::Diff;

/// What the window keeps of Files, as a test keeps it: the Thread its
/// Panel shows and the handles the Panel's row gave the file tabs.
struct Kept {
    shown: Option<ThreadKey>,
    stops: HashMap<PathBuf, FocusHandle>,
    changes: Entity<ChangesView>,
}

/// The Panel's column, which Files fills under the Panel's head.
struct Column(Entity<FilesView>);

impl Render for Column {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().flex_col().child(self.0.clone())
    }
}

fn thread() -> ThreadKey {
    ThreadKey::fixture(1, 7)
}

/// A checkout with a folder and two files, as the Cockpit's tests have it.
fn checkout(name: &str) -> PathBuf {
    let checkout = std::env::temp_dir().join(format!("ferrite-files-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&checkout);
    std::fs::create_dir_all(checkout.join("src")).unwrap();
    std::fs::write(checkout.join("README.md"), "r\n").unwrap();
    std::fs::write(checkout.join("src").join("lib.rs"), "l\n").unwrap();
    checkout
}

/// The production key table, as far as the actions linked here go: the
/// editor's, the Composer's and the toolkit's. The window's own commands
/// are the Cockpit's.
fn bind_keys(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let table = ferrite_ui::keymap::bindings(ferrite_ui::keymap::Platform::Mac);
        let bindings = table
            .into_iter()
            .filter_map(|(keystroke, action, context)| {
                let action = cx.build_action(action, None).ok()?;
                let context = context.map(|context| KeyBindingContextPredicate::parse(context).unwrap().into());
                Some(KeyBinding::load(&keystroke, action, context, false, None, &DummyKeyboardMapper).unwrap())
            })
            .collect::<Vec<_>>();
        cx.bind_keys(bindings);
    });
}

/// Files in a window of its own, `width` wide, showing the Thread's Files
/// in a fresh `checkout`, its tree beside the editor.
fn files_window<'a>(
    name: &str,
    width: f32,
    cx: &'a mut TestAppContext,
) -> (Entity<FilesView>, Entity<Kept>, PathBuf, &'a mut VisualTestContext) {
    cx.update(ferrite_pane::pane::init_components);
    bind_keys(cx);
    let root = checkout(name);
    let kept = cx.new(|cx| {
        let answers = cx.new(|_| ());
        let origin = Source::of(&answers, |_: &(), _: &Diff, _| None);
        Kept {
            shown: Some(thread()),
            stops: HashMap::new(),
            changes: cx.new(|_| ChangesView::new(origin)),
        }
    });
    let inputs = Source::of(&kept, |kept: &Kept, _: &(), _| {
        Some(FilesInputs {
            thread: kept.shown?,
            stops: kept.stops.clone(),
            changes: kept.changes.clone(),
            more: ferrite_ui::components::MenuDoor::new(false, |_, _, _| {}),
        })
    });
    let (column, cx) = mount(cx, |_, cx| Column(cx.new(|_| FilesView::new(inputs))));
    let view = column.read_with(cx, |column, _| column.0.clone());
    cx.simulate_resize(size(px(width), px(800.)));
    view.update(cx, |view, cx| view.make(thread(), root.clone(), None, None, cx));
    tick(cx);
    (view, kept, root, cx)
}

fn tick(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(64));
    cx.run_until_parked();
}

fn open(view: &Entity<FilesView>, path: &Path, keep: bool, cx: &mut VisualTestContext) {
    let path = path.to_path_buf();
    view.update(cx, |view, cx| view.open(thread(), path, None, keep, cx));
    tick(cx);
}

/// Closes the tab at `at`, as its close button or ⌘W on its stop does.
fn close(view: &Entity<FilesView>, at: usize, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.close_tab(thread(), at, cx));
    tick(cx);
}

fn tab_names(view: &Entity<FilesView>, cx: &mut VisualTestContext) -> Vec<(String, bool)> {
    view.read_with(cx, |view, _| view.tab_names(thread()))
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Option<Bounds<Pixels>> {
    cx.update(|window, _| window.debug_bounds(selector))
}

/// The editor of `src/lib.rs`, open in a tab of its own, and what the
/// window keeps of Files (which the test must hold: the view reads it).
fn open_editor<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<FilesView>, Entity<Kept>, PathBuf, Entity<Editor>, &'a mut VisualTestContext) {
    let (view, kept, root, cx) = files_window(name, 1200., cx);
    let file = root.join("src/lib.rs");
    open(&view, &file, true, cx);
    let editor = view.read_with(cx, |view, _| view.shown_editor(thread()).expect("a code file"));
    (view, kept, file, editor, cx)
}

/// Clicks the drawn editor, then types through the focused window as the
/// keyboard does: text as input, Enter as the bound key.
fn type_into(text: &str, cx: &mut VisualTestContext) {
    click(cx, "editor");
    tick(cx);
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            cx.simulate_keystrokes("enter");
        }
        if !line.is_empty() {
            cx.simulate_input(line);
        }
    }
    tick(cx);
}

/// Keystrokes that do not wait for background work, so a write stays in
/// flight while the user keeps typing.
fn press_without_waiting(keys: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        for key in keys.split(' ') {
            window.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx);
        }
    });
}

fn pause_and_settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(AUTO_SAVE_AFTER);
    cx.run_until_parked();
    tick(cx);
}

fn save_state(editor: &Entity<Editor>, cx: &mut VisualTestContext) -> SaveState {
    editor.read_with(cx, |editor, _| editor.save_state().clone())
}

// ------------------------------------------------------------ tabs

#[gpui::test]
fn a_press_previews_and_the_next_replaces_it_until_kept(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("preview", 1200., cx);
    open(&view, &root.join("src/lib.rs"), false, cx);
    assert_eq!(tab_names(&view, cx), [("lib.rs".to_string(), true)]);
    open(&view, &root.join("src/lib.rs"), true, cx);
    assert_eq!(tab_names(&view, cx), [("lib.rs".to_string(), false)], "kept");
    std::fs::write(root.join("b.rs"), "b\n").unwrap();
    std::fs::write(root.join("c.rs"), "c\n").unwrap();
    open(&view, &root.join("b.rs"), false, cx);
    open(&view, &root.join("c.rs"), false, cx);
    assert_eq!(
        tab_names(&view, cx),
        [("lib.rs".to_string(), false), ("c.rs".to_string(), true)],
        "the preview tab is replaced, the kept one stays"
    );
    assert!(shows(cx, "files-tabs"), "two files open, a strip");
    click(cx, "files-tab-close-1");
    assert_eq!(tab_names(&view, cx), [("lib.rs".to_string(), false)], "closed");
    assert!(!shows(cx, "files-tabs"), "one file needs no strip: the tree shows it picked");
    assert!(view.read_with(cx, |view, _| view.tab_stops(thread())).is_empty(), "nor a stop");
}

/// Each file tab is a stop of the Panel's row, as Files declares it: its
/// file, named for it and selected while it shows. The tab is drawn with
/// the handle the row hands back, so the keyboard on it is on the tab:
/// ⏎ shows its file. A tab the row gave no handle is still drawn.
#[gpui::test]
fn each_file_tab_is_drawn_as_the_stop_it_declares(cx: &mut TestAppContext) {
    let (view, kept, root, cx) = files_window("stops", 1200., cx);
    let (a, b) = (root.join("a.rs"), root.join("b.rs"));
    for file in [&a, &b] {
        std::fs::write(file, "x\n").unwrap();
        open(&view, file, true, cx);
    }
    let declared = view.read_with(cx, |view, _| view.tab_stops(thread()));
    assert_eq!(
        declared,
        [(a.clone(), Semantics::tab("a.rs", false)), (b.clone(), Semantics::tab("b.rs", true))],
        "in tab order, the shown file selected"
    );
    assert!(shows(cx, "files-tab-0"), "with no handle yet, the tab is still drawn");

    // The Panel enters them in its row and hands back each one's handle.
    let handles = cx.update(|_, cx| declared.iter().map(|(path, _)| (path.clone(), cx.focus_handle())).collect::<HashMap<_, _>>());
    kept.update(cx, |kept, cx| {
        kept.stops = handles.clone();
        cx.notify();
    });
    tick(cx);
    cx.update(|window, cx| window.focus(&handles[&a], cx));
    tick(cx);
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    tick(cx);
    assert_eq!(view.read_with(cx, |view, _| view.active_path(thread())), Some(a.clone()), "⏎ on a.rs's stop shows it");
    assert_eq!(
        view.read_with(cx, |view, _| view.tab_stops(thread())),
        [(a.clone(), Semantics::tab("a.rs", true)), (b, Semantics::tab("b.rs", false))],
        "and its stop now says so"
    );
    assert!(cx.update(|window, _| handles[&a].is_focused(window)), "the keyboard stays on it");
}

/// Closing a tab beside the shown one leaves the shown file as it is, on
/// either side of it; closing the shown one shows the file that takes its
/// place, the last one's left neighbour.
#[gpui::test]
fn closing_a_tab_shows_another_file_only_when_it_was_the_shown_one(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("close-beside", 1200., cx);
    let [a, b, c, d] = ["a.rs", "b.rs", "c.rs", "d.rs"].map(|name| root.join(name));
    for file in [&a, &b, &c, &d] {
        std::fs::write(file, "x\n").unwrap();
        open(&view, file, true, cx);
    }
    let shown = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.active_path(thread()));
    click(cx, "files-tab-2");
    assert_eq!(shown(cx), Some(c.clone()));
    click(cx, "files-tab-close-0");
    assert_eq!(shown(cx), Some(c.clone()), "a tab left of it closed");
    click(cx, "files-tab-close-2");
    assert_eq!(shown(cx), Some(c), "a tab right of it closed");
    click(cx, "files-tab-close-1");
    assert_eq!(shown(cx), Some(b), "the shown one closed");
}

/// Whether `selector` sits fully inside the Files tabs row.
fn inside_the_row(selector: &'static str, cx: &mut VisualTestContext) -> Option<bool> {
    let strip = bounds(cx, "files-tabs")?;
    let tab = bounds(cx, selector)?;
    Some(tab.left() >= strip.left() - px(1.) && tab.right() <= strip.right() + px(1.))
}

/// Twenty tabs in a narrow window.
fn twenty_tabs<'a>(name: &str, cx: &'a mut TestAppContext) -> (Entity<FilesView>, Entity<Kept>, &'a mut VisualTestContext) {
    let (view, kept, root, cx) = files_window(name, 700., cx);
    for at in 0..20 {
        let file = root.join(format!("file-number-{at}.rs"));
        std::fs::write(&file, "x\n").unwrap();
        open(&view, &file, true, cx);
    }
    tick(cx);
    (view, kept, cx)
}

/// A reveal in a row that is not drawn asks for no frames.
#[gpui::test]
fn a_reveal_in_a_hidden_row_asks_for_no_frames(cx: &mut TestAppContext) {
    let (view, kept, cx) = twenty_tabs("hidden-reveal", cx);
    kept.update(cx, |kept, cx| {
        kept.shown = None;
        cx.notify();
    });
    tick(cx);
    assert!(!shows(cx, "files-tabs"), "the row is hidden");
    view.update(cx, |view, cx| {
        view.reveal_tab(thread(), 3);
        cx.notify();
    });
    tick(cx);
    for _ in 0..4 {
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
    let frames = cx.update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(frames, 0, "the hidden row asks for nothing");
}

/// A tab revealed from the far end lands whole inside the row, and the
/// chevron that appears beside it takes none of the row's width.
#[gpui::test]
fn a_revealed_tab_sits_whole_in_the_row_whatever_the_chevrons_do(cx: &mut TestAppContext) {
    let (view, _kept, cx) = twenty_tabs("reveal", cx);
    let left = bounds(cx, "files-tabs-left").expect("more lies to the left");
    for _ in 0..40 {
        if !shows(cx, "files-tabs-left") {
            break;
        }
        cx.simulate_click(left.center(), Modifiers::none());
        cx.executor().advance_clock(Duration::from_millis(500));
        tick(cx);
    }
    let row = bounds(cx, "files-tabs").unwrap().size.width;
    assert!(shows(cx, "files-tabs-right"), "at the start, more lies right");
    for at in [10, 18, 2] {
        view.update(cx, |view, cx| {
            view.reveal_tab(thread(), at);
            cx.notify();
        });
        tick(cx);
        tick(cx);
        let selector: &'static str = Box::leak(format!("files-tab-{at}").into_boxed_str());
        assert_eq!(inside_the_row(selector, cx), Some(true), "tab {at} lies whole in the row");
        assert_eq!(bounds(cx, "files-tabs").unwrap().size.width, row, "the row kept its width");
    }
}

/// Draws every frame the window asks for, until it asks for none.
fn rest(cx: &mut VisualTestContext) {
    for _ in 0..12 {
        tick(cx);
        if cx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
            return;
        }
    }
    panic!("the window still asks for frames");
}

/// Whatever changes the row's width, the window or the tree beside it, the
/// row comes to rest with the shown tab whole in it and a whole tab at its
/// start.
#[gpui::test]
fn the_shown_tab_stays_in_the_row_as_its_width_changes(cx: &mut TestAppContext) {
    let (view, _kept, cx) = twenty_tabs("widths", cx);
    let tabs: Vec<&'static str> = (0..20).map(|at| &*format!("files-tab-{at}").leak()).collect();
    for at in [19, 12, 5] {
        click(cx, "files-toggle-tree");
        view.update(cx, |view, cx| view.select_tab(thread(), at, cx));
        for width in [1200., 900., 640., 1000., 2000., 700.] {
            cx.simulate_resize(size(px(width), px(800.)));
            for tree in ["as it was", "turned", "turned back"] {
                rest(cx);
                assert_eq!(inside_the_row(tabs[at], cx), Some(true), "tab {at} at {width}, the tree {tree}");
                let row = bounds(cx, "files-tabs").unwrap().left();
                let starts: Vec<Pixels> = tabs.iter().map(|tab| bounds(cx, tab).unwrap().left() - row).collect();
                assert!(starts.iter().any(|start| start.abs() < px(1.)), "a cut tab at {width}, the tree {tree}: {starts:?}");
                if tree != "turned back" {
                    click(cx, "files-toggle-tree");
                }
            }
        }
    }
}

/// A Thread with the same id on another machine is another Thread (ADR
/// 0045): its Files hold tabs of their own, closing one leaves this
/// Thread's, and the view draws the Files of the Thread it is given.
#[gpui::test]
fn a_files_view_keeps_two_machines_threads_apart(cx: &mut TestAppContext) {
    let (view, kept, root, cx) = files_window("two-machines", 1200., cx);
    open(&view, &root.join("src/lib.rs"), true, cx);
    let there = ThreadKey::fixture(u32::MAX, thread().thread().get());
    assert_ne!(thread(), there);
    view.update(cx, |view, cx| {
        view.make(there, root.clone(), None, None, cx);
        view.open(there, root.join("README.md"), None, true, cx);
    });
    tick(cx);
    let names = |at: ThreadKey, view: &Entity<FilesView>, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.tab_names(at));
    assert_eq!(names(thread(), &view, cx), [("lib.rs".to_string(), false)]);
    assert_eq!(names(there, &view, cx), [("README.md".to_string(), false)]);
    let crumbs = |cx: &mut VisualTestContext| shows(cx, "files-prose");
    assert!(!crumbs(cx), "this Thread's code file shows");
    kept.update(cx, |kept, cx| {
        kept.shown = Some(there);
        cx.notify();
    });
    tick(cx);
    assert!(crumbs(cx), "the other Thread's README reads rendered");
    view.update(cx, |view, cx| view.close_tab(there, 0, cx));
    assert!(names(there, &view, cx).is_empty());
    assert_eq!(names(thread(), &view, cx), [("lib.rs".to_string(), false)], "this Thread's stay");
}

// ------------------------------------------------------------ what it asks

/// A press on a file in the tree asks the window to open it, a second
/// press to keep it; a press on a folder opens it here. A right-click asks
/// for the row's menu where it fell, and the menu's verbs act on that row.
#[gpui::test]
fn the_tree_asks_the_window_to_open_a_file_and_for_a_rows_menu(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("tree-asks", 1200., cx);
    #[derive(Debug, PartialEq)]
    enum Asked {
        Open(ThreadKey, PathBuf, bool),
        Menu(ThreadKey, gpui::Point<Pixels>),
        Attach(ThreadKey, PathBuf, bool),
        Other,
    }
    let heard = record(cx, &view, |event: &FilesEvent| match event {
        FilesEvent::Open { thread, path, keep, .. } => Asked::Open(*thread, path.clone(), *keep),
        FilesEvent::Menu { thread, at } => Asked::Menu(*thread, *at),
        FilesEvent::Attach { thread, path, remote } => Asked::Attach(*thread, path.clone(), *remote),
        _ => Asked::Other,
    });
    assert_eq!(view.read_with(cx, |view, _| view.row_names(thread())), ["src", "README.md"]);
    let readme = bounds(cx, "files-row-1").unwrap().center();
    cx.simulate_click(readme, Modifiers::none());
    tick(cx);
    assert_eq!(heard.take(), [Asked::Open(thread(), root.join("README.md"), false)]);
    cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: readme,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        button: gpui::MouseButton::Left,
        position: readme,
        modifiers: Modifiers::none(),
        click_count: 2,
    });
    tick(cx);
    assert_eq!(heard.take(), [Asked::Open(thread(), root.join("README.md"), true)], "a second press keeps it");
    assert!(view.read_with(cx, |view, _| view.tab_names(thread()).is_empty()), "the window opens it, not the tree");

    click(cx, "files-row-0");
    assert_eq!(view.read_with(cx, |view, _| view.row_names(thread())), ["src", "lib.rs", "README.md"], "src opens");
    assert!(heard.take().is_empty(), "a folder asks nothing");

    let lib = bounds(cx, "files-row-1").unwrap().center();
    cx.simulate_mouse_down(lib, gpui::MouseButton::Right, Modifiers::none());
    tick(cx);
    assert_eq!(heard.take(), [Asked::Menu(thread(), lib)]);
    let lib_path = root.join("src").join("lib.rs");
    assert_eq!(view.read_with(cx, |view, _| view.pressed(thread())), Some(lib_path.clone()));
    let relative = Path::new("src").join("lib.rs");
    for (verb, expect) in [
        (Verb::CopyAbsolute, lib_path.to_string_lossy().into_owned()),
        (Verb::CopyRelative, relative.to_string_lossy().into_owned()),
        (Verb::CopyName, "lib.rs".to_string()),
    ] {
        view.update(cx, |view, cx| view.run_verb(thread(), verb, cx));
        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()), Some(expect));
    }
    view.update(cx, |view, cx| view.run_verb(thread(), Verb::Attach, cx));
    assert_eq!(heard.take(), [Asked::Attach(thread(), lib_path, false)]);
    let rows = |on_machine| {
        FilesView::row_rows(on_machine)
            .into_iter()
            .map(|row| row.map(|(item, row)| (item.label.to_string(), row)))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rows(false),
        [
            Some(("Attach as context".into(), Row::Verb(Verb::Attach))),
            Some(("Copy".into(), Row::Sub(Sub::Copy))),
            None,
            Some((format!("Show in {}", ferrite_ui::menu::FILE_MANAGER), Row::Reveal)),
        ]
    );
    assert_eq!(rows(true)[3], None, "a machine has no file manager");
    let copy = view.read_with(cx, |view, _| view.sub_rows(thread(), Sub::Copy));
    assert_eq!(
        copy.into_iter().map(|(item, verb)| (item.label.to_string(), verb)).collect::<Vec<_>>(),
        [
            ("Absolute path".to_string(), Verb::CopyAbsolute),
            ("Relative path".to_string(), Verb::CopyRelative),
            ("Filename".to_string(), Verb::CopyName),
        ]
    );
}

/// The tree's filter is always over it. Go to file gives it the keyboard;
/// it lists the matches only, its ⏎ asks to open the first, and Escape
/// empties it.
#[gpui::test]
fn go_to_file_types_in_the_filter_and_its_enter_opens_the_first_match(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("filter", 1200., cx);
    let heard = record(cx, &view, |event: &FilesEvent| match event {
        FilesEvent::Open { path, keep, .. } => Some((path.clone(), *keep)),
        _ => None,
    });
    let rows = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.row_names(thread()));
    assert!(shows(cx, "files-filter"));
    view.update_in(cx, |view, window, cx| view.go_to_file(thread(), window, cx));
    tick(cx);
    cx.simulate_input("lib");
    tick(cx);
    assert_eq!(rows(cx), ["lib.rs"], "only lib.rs matches");
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(heard.take(), [Some((root.join("src").join("lib.rs"), false))]);
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert_eq!(rows(cx), ["src", "README.md"], "the whole tree again");
}

/// The tree is as wide as its edge is dragged, for every Thread, but never
/// so wide or narrow that it or its file is lost. A double click puts it
/// back.
#[gpui::test]
fn the_trees_edge_drags_its_width(cx: &mut TestAppContext) {
    let (view, _kept, _root, cx) = files_window("edge", 600., cx);
    let tree = |cx: &mut VisualTestContext| f32::from(bounds(cx, "files-tree-column").unwrap().size.width);
    let drag = |to: f32, cx: &mut VisualTestContext| {
        let edge = bounds(cx, "files-tree-edge").unwrap().center();
        cx.simulate_mouse_down(edge, gpui::MouseButton::Left, Modifiers::none());
        for x in [f32::from(edge.x) + 8., to] {
            cx.simulate_mouse_move(gpui::point(px(x), edge.y), gpui::MouseButton::Left, Modifiers::none());
        }
        cx.simulate_mouse_up(gpui::point(px(to), edge.y), gpui::MouseButton::Left, Modifiers::none());
        tick(cx);
    };
    assert_eq!(tree(cx), theme::FILES_TREE_W);
    drag(260., cx);
    assert_eq!(tree(cx), 260.);
    drag(20., cx);
    assert_eq!(tree(cx), TREE_LEAST_W);
    drag(590., cx);
    let editor = f32::from(bounds(cx, "files-editor").unwrap().size.width);
    assert!(editor >= theme::FILES_TREE_W, "the file keeps {editor}");
    view.update(cx, |view, cx| view.set_tree_w(200., cx));
    tick(cx);
    let edge = bounds(cx, "files-tree-edge").unwrap().center();
    for click_count in [1, 2] {
        cx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: edge,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: edge,
            modifiers: Modifiers::none(),
            click_count,
        });
    }
    tick(cx);
    assert_eq!(tree(cx), theme::FILES_TREE_W);
}

/// The head says which file shows and holds what is done with it: its
/// wrap, its text to the clipboard as the buffer has it, the tree away and
/// back, the Files menu. With no file open it holds the tree's alone.
#[gpui::test]
fn the_head_names_the_file_and_holds_its_verbs(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("head", 1200., cx);
    assert!(!shows(cx, "files-name") && !shows(cx, "files-wrap") && !shows(cx, "files-copy"));
    open(&view, &root.join("src/lib.rs"), true, cx);
    assert!(shows(cx, "files-name"));
    let wraps = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.wraps(thread()));
    assert_eq!(wraps(cx), Some(true));
    click(cx, "files-wrap");
    assert_eq!(wraps(cx), Some(false));
    type_into("// new\n", cx);
    click(cx, "files-copy");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("// new\nl\n"));
    click(cx, "files-toggle-tree");
    assert!(!shows(cx, "files-tree-column"));
    click(cx, "files-toggle-tree");
    assert!(shows(cx, "files-tree-column"));
    let asked = record(cx, &view, |event: &FilesEvent| matches!(event, FilesEvent::MoreButton { .. }));
    click(cx, "files-more");
    assert_eq!(asked.take(), [true]);
}

/// Text dragged over in the open file offers Cite, which quotes it under
/// its file and lines; the key does the same, and neither has anything to
/// cite without a selection.
#[gpui::test]
fn a_selection_in_the_file_is_cited_with_its_lines(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("cite", 1200., cx);
    let file = root.join("src").join("lib.rs");
    std::fs::write(&file, "one\n    two\nthree\nfour\n").unwrap();
    open(&view, &file, true, cx);
    let heard = record(cx, &view, |event: &FilesEvent| match event {
        FilesEvent::Cite { quote, .. } => Some(quote.clone()),
        _ => None,
    });
    let key = |cx: &mut VisualTestContext| {
        view.update_in(cx, |view, window, cx| view.cite_selection(thread(), window, cx))
    };
    click(cx, "editor");
    tick(cx);
    assert!(!shows(cx, "files-cite"), "nothing is selected");
    assert!(!key(cx));

    let line = |cx: &mut VisualTestContext, at: usize| {
        bounds(cx, Box::leak(format!("editor-line-{at}").into_boxed_str())).expect("a line")
    };
    let (from, to) = (line(cx, 1), line(cx, 2));
    let (from, to) = (gpui::point(from.left() + px(1.), from.center().y), gpui::point(to.right() - px(1.), to.center().y));
    cx.simulate_mouse_down(from, gpui::MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, gpui::MouseButton::Left, Modifiers::none());
    tick(cx);
    let quote = "src/lib.rs:2-3\n    two\nthree".to_string();
    click(cx, "files-cite");
    assert_eq!(heard.take(), [Some(quote.clone())]);
    assert!(!shows(cx, "files-cite"), "the pill goes with its press");
    assert!(key(cx), "the selection still stands for the key");
    assert_eq!(heard.take(), [Some(quote)]);
}

/// `?` and words ask the window what is inside the files. Its answer lists
/// a row for each match, which asks for its file at that line; an answer to
/// words since changed is dropped, and the last one stands until the next.
#[gpui::test]
fn a_question_mark_asks_for_a_search_and_lists_its_matches(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("search", 1200., cx);
    #[derive(Debug, PartialEq)]
    enum Asked {
        Search(String),
        Open(PathBuf, Option<u32>),
        Other,
    }
    let heard = record(cx, &view, |event: &FilesEvent| match event {
        FilesEvent::Search { query, .. } => Asked::Search(query.clone()),
        FilesEvent::Open { path, line, .. } => Asked::Open(path.clone(), *line),
        _ => Asked::Other,
    });
    let filter = |text: &str, cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| view.set_filter_for_test(thread(), text, cx));
        tick(cx);
    };
    let answer = |query: &str, lines: &[u64], cx: &mut VisualTestContext| {
        let hit = |line: &u64| ferrite_reviewr::search::CodeHit {
            path: "src/lib.rs".into(),
            line: *line,
            text: "    let needle = 1;".into(),
            spans: Vec::new(),
        };
        let results = SearchResults { code: lines.iter().map(hit).collect(), ..Default::default() };
        view.update(cx, |view, cx| view.land_search(thread(), query, Ok(results), cx));
        tick(cx);
    };
    let rows = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.row_names(thread()).len());

    filter("?", cx);
    assert!(heard.take().is_empty(), "nothing to search for yet");
    assert_eq!(rows(cx), 0);
    filter("? need", cx);
    filter("? needle", cx);
    assert_eq!(heard.take(), [Asked::Search("need".into()), Asked::Search("needle".into())]);
    answer("need", &[1], cx);
    assert_eq!(rows(cx), 0, "the filter has moved on");
    assert!(shows(cx, "files-tree-note"), "still searching");
    answer("needle", &[4, 9], cx);
    assert_eq!(rows(cx), 2);
    click(cx, "files-row-1");
    assert_eq!(heard.take(), [Asked::Open(root.join("src/lib.rs"), Some(9))]);

    filter("?needles", cx);
    assert_eq!(rows(cx), 2, "the last matches stand until the next answer");
    answer("needles", &[], cx);
    assert_eq!(rows(cx), 0);
    assert!(shows(cx, "files-tree-note"), "nothing matched, and it says so");

    filter("?needle", cx);
    answer("needle", &[4, 9], cx);
    let picked = |cx: &mut VisualTestContext| {
        ["files-row-0", "files-row-1"].map(|row| fill(cx, row) == Some(ferrite_ui::theme::SEL.into()))
    };
    let file = root.join("src/lib.rs");
    view.update(cx, |view, cx| view.open(thread(), file.clone(), Some(9), false, cx));
    tick(cx);
    assert_eq!(picked(cx), [false, true], "the match opened, not every one in its file");
    view.update(cx, |view, cx| view.open(thread(), file, Some(4), false, cx));
    tick(cx);
    assert_eq!(picked(cx), [true, false]);

    filter("lib", cx);
    let note = |cx: &mut VisualTestContext| cx.update(|window, _| window.debug_text("files-tree-note"));
    assert_eq!(picked(cx)[0], true, "the open file, by its name");
    assert_eq!(note(cx), None);
    filter("libz", cx);
    assert_eq!(note(cx), Some(vec!["No matches".into()]), "a name no file has");
    filter("lib", cx);
    assert_eq!(view.read_with(cx, |view, _| view.row_names(thread())), ["lib.rs"], "file names again");
}

/// A right-click in the tree off its rows asks for the Files menu where
/// it fell; one on a row asks for the row's.
#[gpui::test]
fn a_right_click_off_the_trees_rows_asks_for_the_files_menu(cx: &mut TestAppContext) {
    let (view, _kept, _root, cx) = files_window("files-menu", 1200., cx);
    let heard = record(cx, &view, |event: &FilesEvent| match event {
        FilesEvent::More { thread, at } => Some(("files", *thread, *at)),
        FilesEvent::Menu { thread, at } => Some(("row", *thread, *at)),
        _ => None,
    });
    let tree = bounds(cx, "files-tree-column").expect("the tree");
    let below = gpui::point(tree.center().x, tree.bottom() - px(20.));
    cx.simulate_mouse_down(below, gpui::MouseButton::Right, Modifiers::none());
    tick(cx);
    assert_eq!(heard.take(), [Some(("files", thread(), below))]);
    let row = bounds(cx, "files-row-0").unwrap().center();
    cx.simulate_mouse_down(row, gpui::MouseButton::Right, Modifiers::none());
    tick(cx);
    assert_eq!(heard.take(), [Some(("row", thread(), row))]);
}

/// The Files menu holds the tree's two verbs and its five settings,
/// checked as they stand, and each takes effect.
#[gpui::test]
fn the_files_menu_holds_the_trees_verbs_and_its_settings_and_they_take_effect(cx: &mut TestAppContext) {
    let (view, _kept, _root, cx) = files_window("more", 1200., cx);
    let rows = |view: &Entity<FilesView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            view.more_rows(thread())
                .into_iter()
                .flatten()
                .map(|(item, row)| (item.label.to_string(), item.checked, row))
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        rows(&view, cx),
        [
            ("Refresh file tree".into(), false, Row::Verb(Verb::Refresh)),
            ("Collapse all folders".into(), false, Row::Verb(Verb::CollapseAll)),
            ("Show file tree".into(), true, Row::Verb(Verb::ToggleTree)),
            ("Preview tabs".into(), true, Row::Verb(Verb::TogglePreviewTabs)),
            ("Auto save".into(), true, Row::Verb(Verb::ToggleAutoSave)),
            ("Word wrap".into(), true, Row::Verb(Verb::ToggleWrap)),
            ("Tab size".into(), false, Row::Sub(Sub::TabSize)),
        ]
    );
    for verb in [Verb::ToggleTree, Verb::TogglePreviewTabs, Verb::ToggleAutoSave, Verb::ToggleWrap] {
        view.update(cx, |view, cx| view.run_verb(thread(), verb, cx));
    }
    tick(cx);
    assert!(!shows(cx, "files-tree-column"), "the tree hides");
    assert!(rows(&view, cx).iter().all(|(_, checked, _)| !checked), "each setting is off");
    assert_eq!(view.read_with(cx, |view, _| view.wraps(thread())), Some(false));
    view.update(cx, |view, cx| view.run_verb(thread(), Verb::ToggleTree, cx));
    tick(cx);
    assert!(shows(cx, "files-tree-column"));
    let sizes = view.read_with(cx, |view, _| view.sub_rows(thread(), Sub::TabSize));
    assert_eq!(sizes.iter().filter(|(item, _)| item.checked).count(), 1);
    assert_eq!(sizes.iter().find(|(item, _)| item.checked).map(|(_, verb)| *verb), Some(Verb::TabSize(4)));
    view.update(cx, |view, cx| view.run_verb(thread(), Verb::TabSize(2), cx));
    let sizes = view.read_with(cx, |view, _| view.sub_rows(thread(), Sub::TabSize));
    assert_eq!(sizes.iter().find(|(item, _)| item.checked).map(|(_, verb)| *verb), Some(Verb::TabSize(2)));
}

// ------------------------------------------------------------ the tree

#[gpui::test]
fn the_tree_reads_git_status_off_the_ui_thread(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("status", 1200., cx);
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).current_dir(&root).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "a"]);
    let readme = root.join("README.md");
    std::fs::write(&readme, "changed\n").unwrap();
    view.update(cx, |view, cx| view.refresh(thread(), cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.status_for_test(thread(), &readme)),
        None,
        "the UI thread did not wait for git"
    );
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.status_for_test(thread(), &readme)), Some(Status::Modified));
}

fn rows_drawn(cx: &mut VisualTestContext) -> usize {
    (0..12)
        .filter(|at| shows(cx, &format!("files-row-{at}")))
        .count()
}

#[gpui::test]
fn refresh_shows_a_file_made_after_the_tree_was_read(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("refresh", 1200., cx);
    let before = rows_drawn(cx);
    std::fs::write(root.join("made-later.rs"), "x\n").unwrap();
    tick(cx);
    assert_eq!(rows_drawn(cx), before, "nothing reads the disk by itself");
    view.update(cx, |view, cx| view.run_verb(thread(), Verb::Refresh, cx));
    tick(cx);
    assert_eq!(rows_drawn(cx), before + 1, "the new file's row");
}

// ------------------------------------------------------------ reading

#[gpui::test]
fn prose_reads_rendered_until_its_source_is_asked_for(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("prose", 1200., cx);
    open(&view, &root.join("README.md"), false, cx);
    assert!(shows(cx, "files-prose"));
    assert!(view.read_with(cx, |view, _| view.shown_editor(thread()).is_none()));
    click(cx, "files-show-source");
    assert!(!shows(cx, "files-prose"));
    assert!(shows(cx, "editor"));
    assert!(view.read_with(cx, |view, _| view.shown_editor(thread()).is_some()));
}

#[gpui::test]
fn prose_edits_in_its_source_saves_and_reads_the_edit_rendered(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("prose-edit", 1200., cx);
    for name in ["README.md", "notes.txt"] {
        let file = root.join(name);
        std::fs::write(&file, "start\n").unwrap();
        open(&view, &file, false, cx);
        click(cx, "files-show-source");
        type_into("// hi\n", cx);
        pause_and_settle(cx);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "// hi\nstart\n", "{name} saved");
        click(cx, "files-show-rendered");
        assert!(shows(cx, "files-prose"), "{name} reads rendered again");
        let markup = view.read_with(cx, |view, _| view.rendered_markup(thread()));
        assert!(markup.is_some_and(|markup| markup.contains("hi")), "{name} shows the edit");
    }
}

/// A rendered file reads what the disk holds now, as its source does, an
/// open find bar's count with it.
#[gpui::test]
fn a_rendered_file_follows_the_disk(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("prose-follow", 1200., cx);
    let file = root.join("README.md");
    std::fs::write(&file, "one draft\n").unwrap();
    open(&view, &file, false, cx);
    view.update_in(cx, |view, window, cx| view.open_find(thread(), true, window, cx));
    tick(cx);
    cx.simulate_input("draft");
    tick(cx);
    let count = |cx: &mut VisualTestContext| {
        view.update(cx, |view, _| view.prose_find_for_test(thread()).and_then(|(count, _)| count))
    };
    assert_eq!(count(cx).as_deref(), Some("1 of 1"));

    std::fs::write(&file, "one draft\n\nanother draft\n").unwrap();
    view.update(cx, |view, cx| view.follow_disk(thread(), cx));
    tick(cx);
    assert!(shows(cx, "files-prose"), "it still reads rendered");
    let markup = view.read_with(cx, |view, _| view.rendered_markup(thread()));
    assert_eq!(markup.as_deref(), Some("one draft\n\nanother draft\n"));
    assert_eq!(count(cx).as_deref(), Some("1 of 2"), "the bar searches the new text");
}

/// Files brought forward again shows what changed while it was away: the
/// open files' text, as well as the tree.
#[gpui::test]
fn files_brought_forward_reads_its_open_files_again(cx: &mut TestAppContext) {
    let (view, _kept, file, editor, cx) = open_editor("forward", cx);
    std::fs::write(&file, "from a terminal\n").unwrap();
    view.update(cx, |view, cx| view.refresh(thread(), cx));
    tick(cx);
    assert_eq!(editor.read_with(cx, |editor, _| editor.text().to_string()), "from a terminal\n");
}

#[gpui::test]
fn a_line_for_a_markdown_file_opens_its_source_there(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("prose-line", 1200., cx);
    let file = root.join("README.md");
    let text: String = (1..=120).map(|line| format!("line {line}\n")).collect();
    std::fs::write(&file, text).unwrap();
    open(&view, &file, false, cx);
    assert!(shows(cx, "files-prose"));
    view.update(cx, |view, cx| view.open(thread(), file.clone(), Some(80), false, cx));
    tick(cx);
    assert!(!shows(cx, "files-prose"), "the source shows the line");
    let editor = view.read_with(cx, |view, _| view.shown_editor(thread()).expect("source"));
    assert_eq!(editor.read_with(cx, |editor, _| editor.caret_line_for_test()), 80);
    click(cx, "files-show-rendered");
    assert!(shows(cx, "files-prose"));
    assert_eq!(tab_names(&view, cx).len(), 1, "the file stayed one tab");
}

// ------------------------------------------------------------ the editor

#[gpui::test]
fn typing_edits_the_file_and_auto_save_writes_it_after_a_pause(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("edit", 1200., cx);
    let file = root.join("src/lib.rs");
    open(&view, &file, false, cx);
    let editor = view.read_with(cx, |view, _| view.shown_editor(thread()).expect("a code file"));
    type_into("// hi\n", cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "l\n", "not yet");
    assert_eq!(tab_names(&view, cx), [("lib.rs".to_string(), false)], "typing keeps a preview tab");
    cx.executor().advance_clock(AUTO_SAVE_AFTER);
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "// hi\nl\n");
    assert!(!editor.read_with(cx, |editor, _| editor.is_dirty()));
}

/// PageDown and PageUp pass over nothing where lines wrap, each onto more or
/// fewer rows, and reach either end.
#[gpui::test]
fn a_page_passes_over_no_wrapped_line(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("page-wrapped", 1200., cx);
    let file = root.join("src/lib.rs");
    let text: String = (0..200).map(|line| format!("line {line} {}\n", "word ".repeat(line * 37 % 200))).collect();
    std::fs::write(&file, text).unwrap();
    open(&view, &file, true, cx);
    let editor = view.read_with(cx, |view, _| view.shown_editor(thread()).expect("a code file"));
    type_into("", cx);
    // The lines whole in view, and the caret's.
    let shown = |cx: &mut VisualTestContext| {
        editor.read_with(cx, |editor, _| {
            let whole = (1..=201).filter(|line| editor.line_in_view_for_test(*line)).collect::<Vec<_>>();
            (whole[0], *whole.last().unwrap(), editor.caret_line_for_test())
        })
    };
    for (key, end) in [("pagedown", 201), ("pageup", 1)] {
        let mut at = shown(cx);
        while at.2 != end {
            cx.simulate_keystrokes(key);
            tick(cx);
            let next = shown(cx);
            let follows = if end == 1 { next.1 + 1 >= at.0 && next.0 <= at.0 } else { next.0 <= at.1 + 1 && next.1 >= at.1 };
            assert!(follows, "{key}: {at:?} then {next:?}");
            assert!((next.0..=next.1).contains(&next.2), "{key}: the caret is in view: {next:?}");
            assert_ne!(at, next, "{key}: it moves on");
            at = next;
        }
        assert!(if end == 1 { at.0 == 1 } else { at.1 == 201 }, "{key}: {at:?}");
    }
}

/// Nor over any part of a line taller than the view, with the caret in what
/// shows, where typing leaves the view.
#[gpui::test]
fn a_page_shows_every_part_of_a_line_taller_than_the_view(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("page-tall", 1200., cx);
    let file = root.join("src/lib.rs");
    let text: String = (0..30).map(|line| format!("line {line} {}\n", "word ".repeat(if line % 7 == 3 { 9000 } else { line }))).collect();
    std::fs::write(&file, text).unwrap();
    open(&view, &file, true, cx);
    let editor = view.read_with(cx, |view, _| view.shown_editor(thread()).expect("a code file"));
    type_into("", cx);
    for (key, end) in [("pagedown", 31), ("pageup", 1)] {
        // How far into each line it has been seen, from the end it came from.
        let mut seen = std::collections::HashMap::<usize, f32>::new();
        for _ in 0..200 {
            editor.read_with(cx, |editor, _| {
                for line in 1..=31 {
                    let Some((part, height)) = editor.part_in_view_for_test(line) else { continue };
                    let (from, to) = if end == 1 { (height - part.end, height - part.start) } else { (part.start, part.end) };
                    let so_far = seen.entry(line).or_default();
                    assert!(from <= *so_far + 1., "{key}: line {line} from {so_far} to {from} never showed");
                    *so_far = so_far.max(to);
                }
            });
            if editor.read_with(cx, |editor, _| editor.caret_line_for_test()) == end {
                break;
            }
            editor.read_with(cx, |editor, _| editor.caret_drawn_in_view_for_test());
            cx.simulate_keystrokes(key);
            tick(cx);
            assert!(editor.read_with(cx, |editor, _| editor.caret_drawn_in_view_for_test()), "{key}: the caret is in view");
        }
        assert_eq!(seen.len(), 31, "{key}: every line showed");
    }
    // Into the first tall line, where a letter typed moves nothing.
    for _ in 0..3 {
        cx.simulate_keystrokes("pagedown");
        tick(cx);
    }
    let shown = |cx: &mut VisualTestContext| editor.read_with(cx, |editor, _| editor.part_in_view_for_test(4).unwrap().0);
    let before = shown(cx);
    assert!(before.start > 0.);
    type_into("x", cx);
    assert_eq!(shown(cx), before);
    assert!(editor.read_with(cx, |editor, _| editor.caret_drawn_in_view_for_test()));
}

/// The caret is in view after every key, whatever the lines it goes through
/// wrap to, and so is the line a search opens.
#[gpui::test]
fn the_caret_stays_in_view_among_wrapped_lines(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("caret-wrapped", 1200., cx);
    let file = root.join("src/lib.rs");
    let text: String = (0..80).map(|line| format!("line {line} {}\n", "word ".repeat(if line == 40 { 9000 } else { 900 }))).collect();
    std::fs::write(&file, text).unwrap();
    open(&view, &file, true, cx);
    let editor = view.read_with(cx, |view, _| view.shown_editor(thread()).expect("a code file"));
    type_into("", cx);
    let in_view = |what: &str, cx: &mut VisualTestContext| {
        editor.read_with(cx, |editor, _| editor.caret_drawn_in_view_for_test());
        cx.update(|window, _| window.refresh());
        tick(cx);
        assert!(editor.read_with(cx, |editor, _| editor.caret_drawn_in_view_for_test()), "{what}");
    };
    let press = |key: &str, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes(key);
        tick(cx);
        in_view(key, cx);
    };
    for line in [60, 41, 5] {
        editor.update(cx, |editor, cx| editor.go_to_line(line, cx));
        tick(cx);
        in_view(&format!("line {line}"), cx);
    }
    for key in ["down", "up"] {
        for _ in 0..45 {
            press(key, cx);
        }
    }
    editor.update(cx, |editor, cx| editor.go_to_line(41, cx));
    tick(cx);
    for key in ["end", "left", "right", "up", "down", "home", "right", "end"] {
        press(key, cx);
    }
    // Split in the middle of the line, the view stays about there.
    editor.update(cx, |editor, cx| editor.go_to_line(41, cx));
    for _ in 0..2 {
        press("pagedown", cx);
    }
    let from = |cx: &mut VisualTestContext| editor.read_with(cx, |editor, _| editor.part_in_view_for_test(41).unwrap().0.start);
    let before = from(cx);
    assert!(before > 0.);
    press("enter", cx);
    assert_eq!(from(cx), before);
    // Undo selects the line break it puts back, which draws no caret.
    for key in ["x", "backspace", "backspace", "cmd-z right"] {
        press(key, cx);
    }
}

/// A double click takes the word it is on in a line cut by the view's edge,
/// and a key that keeps the caret on a row in view scrolls nothing.
#[gpui::test]
fn a_press_in_a_line_partly_in_view_moves_nothing(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("press-part", 1200., cx);
    let file = root.join("src/lib.rs");
    std::fs::write(&file, format!("{}\n", "word ".repeat(180)).repeat(80)).unwrap();
    open(&view, &file, true, cx);
    let editor = view.read_with(cx, |view, _| view.shown_editor(thread()).expect("a code file"));
    type_into("", cx);
    let shown = |cx: &mut VisualTestContext| {
        editor.read_with(cx, |editor, _| (1..=80).map(|line| editor.part_in_view_for_test(line)).collect::<Vec<_>>())
    };
    let bounds = cx.debug_bounds("editor").unwrap();
    let mut cut = 0;
    for from_edge in [6., 30., 60., 90.] {
        for (y, edge) in [(bounds.top() + px(from_edge), "top"), (bounds.bottom() - px(from_edge), "bottom")] {
            let wheel = gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-57.)));
            cx.simulate_event(gpui::ScrollWheelEvent { position: bounds.center(), delta: wheel, ..Default::default() });
            tick(cx);
            let (before, at) = (shown(cx), gpui::point(bounds.left() + px(150.), y));
            cut += before.iter().flatten().filter(|(part, height)| part.end - part.start < *height - 1.).count();
            let mut pressed = Vec::new();
            for click_count in [1, 2] {
                cx.simulate_event(gpui::MouseDownEvent { position: at, click_count, button: gpui::MouseButton::Left, ..Default::default() });
                cx.simulate_event(gpui::MouseUpEvent { position: at, click_count, button: gpui::MouseButton::Left, ..Default::default() });
                tick(cx);
                assert_eq!(shown(cx), before, "press {click_count}, {from_edge} from the {edge}");
                pressed.push(editor.read_with(cx, |editor, _| editor.caret_for_test()));
            }
            assert!((0..=5).contains(&(pressed[1] - pressed[0])), "{from_edge} from the {edge}: another word");
        }
    }
    assert!(cut >= 8, "the edges cut lines");
    cx.simulate_click(bounds.center(), Modifiers::none());
    let before = shown(cx);
    for key in ["right", "left", "shift-right"] {
        cx.simulate_keystrokes(key);
        tick(cx);
        assert_eq!(shown(cx), before, "{key}");
    }
}

/// A hit stepped back to is not left under the find bar.
#[gpui::test]
fn a_hit_above_the_view_shows_below_the_find_bar(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("hit-above", 1200., cx);
    let file = root.join("src/lib.rs");
    let text: String = (1..=300).map(|line| if line % 50 == 0 { "needle\n" } else { "a line\n" }).collect();
    std::fs::write(&file, text).unwrap();
    open(&view, &file, true, cx);
    let editor = view.read_with(cx, |view, _| view.shown_editor(thread()).expect("a code file"));
    type_into("", cx);
    cx.simulate_keystrokes("cmd-f");
    tick(cx);
    cx.simulate_input("needle");
    tick(cx);
    for line in [300, 250, 200, 150, 100, 50] {
        // Its line just above the view, as after a scroll.
        editor.update(cx, |editor, cx| editor.top_at_for_test(line + 1, cx));
        tick(cx);
        cx.simulate_keystrokes("shift-enter");
        tick(cx);
        let top = editor.read_with(cx, |editor, _| editor.line_top_for_test(line)).unwrap();
        assert!(top >= ferrite_pane::find::BAR_FOOT - 1., "line {line} is {top} from the top");
    }
}

/// Undo before anything is typed leaves the file as it was opened.
#[gpui::test]
fn undo_with_nothing_typed_leaves_the_file_alone(cx: &mut TestAppContext) {
    let (_view, _kept, file, editor, cx) = open_editor("undo-nothing", cx);
    let before = std::fs::read_to_string(&file).unwrap();
    type_into("", cx);
    cx.simulate_keystrokes("cmd-z");
    pause_and_settle(cx);
    assert_eq!(editor.read_with(cx, |editor, _| editor.text().to_string()), before);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
}

/// What is typed in the middle of the view leaves the view where it is.
#[gpui::test]
fn typing_moves_the_view_only_when_the_caret_leaves_it(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("typing-view", 1200., cx);
    let file = root.join("src/lib.rs");
    std::fs::write(&file, "a line\n".repeat(300)).unwrap();
    open(&view, &file, true, cx);
    let editor = view.read_with(cx, |view, _| view.shown_editor(thread()).expect("a code file"));
    type_into("", cx);
    for _ in 0..3 {
        cx.simulate_keystrokes("pagedown");
        tick(cx);
    }
    let top = |cx: &mut VisualTestContext| editor.read_with(cx, |editor, _| editor.top_line_for_test());
    let before = top(cx);
    for key in ["x", "enter", "enter", "backspace", "x"] {
        cx.simulate_keystrokes(key);
        tick(cx);
        assert_eq!(top(cx), before, "{key} moved the view");
    }
    for _ in 0..60 {
        cx.simulate_keystrokes("enter");
        tick(cx);
        editor.read_with(cx, |editor, _| {
            assert!(editor.line_in_view_for_test(editor.caret_line_for_test()), "the caret is in view");
        });
    }
    assert!(top(cx) > before);
}

#[gpui::test]
fn typing_replaces_selected_file_text_through_platform_input(cx: &mut TestAppContext) {
    let (_view, _kept, file, _editor, cx) = open_editor("replace-selection", cx);
    type_into("", cx);
    cx.simulate_keystrokes("cmd-a");
    tick(cx);
    cx.simulate_input("replacement");
    tick(cx);
    cx.simulate_keystrokes("cmd-s");
    tick(cx);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "replacement");
}

#[gpui::test]
fn a_refused_write_keeps_the_buffer_and_retry_writes_it(cx: &mut TestAppContext) {
    let (view, _kept, file, editor, cx) = open_editor("refused", cx);
    editor.update(cx, |editor, _| editor.refuse_writes());
    type_into("// hi\n", cx);
    pause_and_settle(cx);
    assert!(matches!(save_state(&editor, cx), SaveState::Failed(_)));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "l\n");
    assert!(shows(cx, "editor-status"), "the failure shows");

    close(&view, 0, cx);
    pause_and_settle(cx);
    assert_eq!(tab_names(&view, cx).len(), 1, "closing keeps the unsaved tab");
    assert!(editor.read_with(cx, |e, _| e.text().contains("// hi")));

    editor.update(cx, |editor, _| editor.allow_writes());
    click(cx, "editor-retry");
    pause_and_settle(cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "// hi\nl\n");
    assert_eq!(save_state(&editor, cx), SaveState::Saved);
    assert!(!shows(cx, "editor-status"));
}

#[gpui::test]
fn discarding_a_failed_buffer_closes_the_tab(cx: &mut TestAppContext) {
    let (view, _kept, file, editor, cx) = open_editor("discard", cx);
    editor.update(cx, |editor, _| editor.refuse_writes());
    type_into("// hi\n", cx);
    close(&view, 0, cx);
    pause_and_settle(cx);
    assert_eq!(tab_names(&view, cx).len(), 1);
    click(cx, "editor-discard");
    assert!(tab_names(&view, cx).is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "l\n");
}

/// Closing an edited tab writes it, then closes it, and tells the window
/// which tab went and where it stood, so the keyboard can go on.
#[gpui::test]
fn closing_a_dirty_tab_writes_it_then_closes(cx: &mut TestAppContext) {
    let (view, _kept, file, _editor, cx) = open_editor("close-dirty", cx);
    let heard = record(cx, &view, |event: &FilesEvent| match event {
        FilesEvent::Closed { thread, path, at } => Some((*thread, path.clone(), *at)),
        _ => None,
    });
    type_into("// hi\n", cx);
    close(&view, 0, cx);
    assert!(tab_names(&view, cx).is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "// hi\nl\n");
    assert_eq!(heard.take(), [Some((thread(), file, 0))]);
}

/// A buffer with no edits of its own takes its file's new text, its caret
/// keeping its line and column; an edited one is left to its owner.
#[gpui::test]
fn a_clean_buffer_follows_its_file_and_keeps_its_caret(cx: &mut TestAppContext) {
    let (view, _kept, file, editor, cx) = open_editor("follow-caret", cx);
    std::fs::write(&file, "alpha\nbeta\ngamma\n").unwrap();
    view.update(cx, |view, cx| view.follow_disk(thread(), cx));
    tick(cx);
    click(cx, "editor");
    cx.simulate_keystrokes("down down");
    tick(cx);
    let caret = editor.read_with(cx, |e, _| e.caret_for_test());
    assert!(caret > 0, "the caret is off the first line");
    std::fs::write(&file, "a\nBETA\ngamma\n").unwrap();
    view.update(cx, |view, cx| view.follow_disk(thread(), cx));
    tick(cx);
    assert_eq!(editor.read_with(cx, |e, _| e.text().to_string()), "a\nBETA\ngamma\n");
    assert_eq!(
        editor.read_with(cx, |e, _| e.caret_for_test()),
        caret - "lpha".len(),
        "the caret keeps its line and column when a line above it shrinks"
    );
    type_into("// mine\n", cx);
    std::fs::write(&file, "agent again\n").unwrap();
    view.update(cx, |view, cx| view.follow_disk(thread(), cx));
    tick(cx);
    assert!(editor.read_with(cx, |e, _| e.text().contains("// mine")), "an edited buffer is left to its owner");
}

#[gpui::test]
fn an_external_edit_is_not_overwritten_until_the_user_chooses(cx: &mut TestAppContext) {
    let (_view, _kept, file, editor, cx) = open_editor("external", cx);
    std::fs::write(&file, "agent\n").unwrap();
    type_into("// hi\n", cx);
    pause_and_settle(cx);
    assert_eq!(save_state(&editor, cx), SaveState::Conflict);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "agent\n", "the agent's edit survives");
    assert!(shows(cx, "editor-overwrite"));

    click(cx, "editor-reload");
    assert_eq!(editor.read_with(cx, |e, _| e.text().to_string()), "agent\n");
    assert!(!editor.read_with(cx, |e, _| e.is_dirty()));

    std::fs::write(&file, "agent again\n").unwrap();
    type_into("// mine\n", cx);
    pause_and_settle(cx);
    click(cx, "editor-overwrite");
    pause_and_settle(cx);
    assert!(std::fs::read_to_string(&file).unwrap().contains("// mine"));
    assert_eq!(save_state(&editor, cx), SaveState::Saved);
}

/// The question a refused close asks is the source's, so a rendered tab
/// turns to it.
#[gpui::test]
fn closing_a_rendered_file_that_changed_on_disk_shows_the_question(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("prose-conflict", 1200., cx);
    let file = root.join("README.md");
    open(&view, &file, true, cx);
    click(cx, "files-show-source");
    std::fs::write(&file, "agent\n").unwrap();
    type_into("mine", cx);
    pause_and_settle(cx);
    click(cx, "files-show-rendered");
    open(&view, &root.join("src/lib.rs"), true, cx);
    close(&view, 0, cx);
    assert_eq!(view.read_with(cx, |view, _| view.active_path(thread())), Some(file.clone()));
    assert!(shows(cx, "editor-overwrite"), "the question shows");
    click(cx, "editor-overwrite");
    pause_and_settle(cx);
    assert!(std::fs::read_to_string(&file).unwrap().contains("mine"));
    assert_eq!(tab_names(&view, cx), [("lib.rs".to_string(), false)], "answered, it closes");
}

/// A file deleted under its tab says so once the tab is shown, until the
/// file is back.
#[gpui::test]
fn a_deleted_file_says_so_and_keeps_its_text(cx: &mut TestAppContext) {
    let (view, _kept, file, editor, cx) = open_editor("deleted", cx);
    let text = editor.read_with(cx, |e, _| e.text().to_string());
    open(&view, &file.with_file_name("other.rs"), true, cx);
    std::fs::remove_file(&file).unwrap();
    click(cx, "files-tab-0");
    assert!(editor.read_with(cx, |e, _| e.is_gone()));
    assert!(shows(cx, "files-save-state"), "the row says so");
    assert_eq!(editor.read_with(cx, |e, _| e.text().to_string()), text);
    std::fs::write(&file, &text).unwrap();
    view.update(cx, |view, cx| view.follow_disk(thread(), cx));
    tick(cx);
    assert!(!shows(cx, "files-save-state"));
}

#[gpui::test]
fn a_failed_reload_says_so_and_keeps_the_buffer(cx: &mut TestAppContext) {
    let (_view, _kept, file, editor, cx) = open_editor("reload-fails", cx);
    std::fs::write(&file, "agent\n").unwrap();
    type_into("// hi\n", cx);
    pause_and_settle(cx);
    std::fs::remove_file(&file).unwrap();
    click(cx, "editor-reload");
    assert!(matches!(save_state(&editor, cx), SaveState::ReloadFailed(_)));
    assert!(editor.read_with(cx, |e, _| e.is_dirty()), "the buffer survives");
    assert!(!shows(cx, "editor-discard"));
    assert!(shows(cx, "editor-reload"));
}

#[gpui::test]
fn a_late_write_does_not_mark_newer_edits_saved(cx: &mut TestAppContext) {
    let (_view, _kept, file, editor, cx) = open_editor("late", cx);
    type_into("a", cx);
    press_without_waiting("cmd-s", cx);
    assert!(matches!(save_state(&editor, cx), SaveState::Saving(_)));
    press_without_waiting("b", cx);
    cx.run_until_parked();
    assert!(editor.read_with(cx, |e, _| e.is_dirty()), "the first write does not cover the second edit");
    assert_ne!(save_state(&editor, cx), SaveState::Saved);
    let first = std::fs::read_to_string(&file).unwrap();
    assert!(first.contains('a') && !first.contains('b'), "{first:?}");
    pause_and_settle(cx);
    assert!(std::fs::read_to_string(&file).unwrap().contains("ab"));
    assert_eq!(save_state(&editor, cx), SaveState::Saved);
}

#[gpui::test]
fn a_quit_writes_what_auto_save_had_not_yet(cx: &mut TestAppContext) {
    let (view, _kept, file, _editor, cx) = open_editor("quit", cx);
    type_into("// hi\n", cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "l\n", "not yet");
    view.update(cx, |view, cx| view.flush_for_quit(cx));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "// hi\nl\n");
}

/// A gone Thread's edit still reaches the disk, and its Files go once it
/// has; one the disk refused is still counted when leaving its machine.
#[gpui::test]
fn a_gone_threads_edit_is_kept_until_the_disk_has_it(cx: &mut TestAppContext) {
    let (view, _kept, file, editor, cx) = open_editor("gone", cx);
    editor.update(cx, |editor, cx| editor.type_text("// kept\n", cx));
    view.update(cx, |view, cx| view.forget(|_| false, cx));
    assert!(view.read_with(cx, |view, _| !view.holds(thread())), "the Thread's Files are gone");
    pause_and_settle(cx);
    assert!(std::fs::read_to_string(&file).unwrap().starts_with("// kept\n"), "the edit is on disk");
    let machine = thread().machine();
    assert_eq!(view.read_with(cx, |view, cx| view.unsaved_at_leaving(machine, cx)), None);
    view.update(cx, |view, cx| view.forget(|_| false, cx));

    let other = checkout("gone-refused");
    view.update(cx, |view, cx| {
        view.make(thread(), other.clone(), None, None, cx);
        view.open(thread(), other.join("src/lib.rs"), None, true, cx);
    });
    tick(cx);
    let refused = view.read_with(cx, |view, _| view.shown_editor(thread()).unwrap());
    assert_ne!(refused, editor);
    refused.update(cx, |editor, _| editor.refuse_writes());
    refused.update(cx, |editor, cx| editor.type_text("// lost\n", cx));
    view.update(cx, |view, cx| view.forget(|_| false, cx));
    pause_and_settle(cx);
    assert_eq!(view.read_with(cx, |view, cx| view.unsaved_at_leaving(machine, cx)), Some(1), "named when leaving");
    let elsewhere = ThreadKey::fixture(2, 7).machine();
    assert_eq!(view.read_with(cx, |view, cx| view.unsaved_at_leaving(elsewhere, cx)), None, "only by its own machine");
}

/// A CSV file reads as its table, follows the disk, and edits in its
/// source, which is also what find searches.
#[gpui::test]
fn a_csv_reads_as_its_table(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("csv", 1200., cx);
    let file = root.join("sizes.csv");
    std::fs::write(&file, "name,lines\na.rs,10\n").unwrap();
    open(&view, &file, false, cx);
    assert!(shows(cx, "files-table-head") && shows(cx, "files-table-row-0"));
    assert!(!shows(cx, "files-table-row-1"));

    std::fs::write(&file, "name,lines\na.rs,10\nb.rs,20\n").unwrap();
    view.update(cx, |view, cx| view.follow_disk(thread(), cx));
    tick(cx);
    assert!(shows(cx, "files-table-row-1"), "the row written since");

    click(cx, "files-show-source");
    assert!(!shows(cx, "files-table") && shows(cx, "editor-line-0"));
    click(cx, "files-show-rendered");
    assert!(shows(cx, "files-table"));
    assert!(view.update_in(cx, |view, window, cx| view.open_find(thread(), true, window, cx)));
    tick(cx);
    assert!(!shows(cx, "files-table"), "find is the source's");
}

/// A PDF shows its pages in one column, those near the reader drawn, and
/// follows the disk; one that cannot be read says so and still opens in
/// the default app.
#[cfg(any(windows, target_os = "macos"))]
#[gpui::test]
fn a_pdf_shows_its_pages(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("pdf", 1200., cx);
    let file = root.join("plan.pdf");
    std::fs::write(&file, pdf_pages::sample(&[(200, 100), (200, 100)])).unwrap();
    open(&view, &file, false, cx);
    for _ in 0..4 {
        tick(cx);
    }
    let (one, two) = (bounds(cx, "files-pdf-page-0").unwrap(), bounds(cx, "files-pdf-page-1").unwrap());
    assert!((one.size.width / one.size.height - 2.).abs() < 0.02, "its own shape: {one:?}");
    assert!(two.top() > one.bottom());
    assert_eq!(view.read_with(cx, |view, cx| view.pdf_images(thread(), cx).len()), 2);

    std::fs::write(&file, pdf_pages::sample(&[(200, 100), (400, 100)])).unwrap();
    view.update(cx, |view, cx| view.follow_disk(thread(), cx));
    for _ in 0..4 {
        tick(cx);
    }
    let two = bounds(cx, "files-pdf-page-1").unwrap();
    assert!((two.size.width / two.size.height - 4.).abs() < 0.04, "page two as it is now: {two:?}");

    std::fs::write(&file, "half a file").unwrap();
    view.update(cx, |view, cx| view.follow_disk(thread(), cx));
    tick(cx);
    assert!(!shows(cx, "files-pdf") && shows(cx, "files-open-original"));
}

/// A column is as wide as its widest cell, wherever in the file that is. A
/// cell longer than the widest column reads on in lines of its own.
#[gpui::test]
fn every_cell_of_a_table_reads_in_full(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("csv-cells", 1200., cx);
    cx.simulate_resize(size(px(1200.), px(9000.)));
    let file = root.join("ids.csv");
    let long = "a sentence that goes on, ".repeat(12);
    let rows: String = (1..=250).map(|id| format!("{id},{id}\n")).collect();
    std::fs::write(&file, format!("id,note\n{rows}1000000,\"{long}\"\n1,東京都千代田区\n")).unwrap();
    open(&view, &file, false, cx);
    let row = |at: usize, cx: &mut VisualTestContext| {
        let selector = format!("files-table-row-{at}");
        let height = cx.update(|window, _| window.debug_bounds(&selector)).unwrap().size.height;
        (cx.update(|window, _| window.debug_text(&selector)).unwrap().concat(), height)
    };
    let (short, one_line) = row(0, cx);
    assert_eq!(short, "11");
    let (text, lines) = row(250, cx);
    assert_eq!(text, format!("1000000{long}"));
    assert!(lines > one_line * 3., "{lines}");
    assert_eq!(row(251, cx), ("1東京都千代田区".into(), one_line));
}

/// A wheel turned down a table moves its rows and not its columns, and how far
/// across one table was read is not where the next one starts.
#[gpui::test]
fn a_table_scrolls_across_on_its_own(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("csv-across", 1200., cx);
    let wide: String = (0..90).map(|_| format!("{}\n", ["a wide cell of a table"; 30].join(","))).collect();
    let left = |cx: &mut VisualTestContext| bounds(cx, "files-table-head").unwrap().left();
    let wheel = |x: f32, y: f32, cx: &mut VisualTestContext| {
        let position = bounds(cx, "files-table").unwrap().center();
        cx.simulate_event(gpui::ScrollWheelEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(x), px(y))),
            ..Default::default()
        });
        tick(cx);
    };
    for name in ["one.csv", "two.csv"] {
        std::fs::write(root.join(name), &wide).unwrap();
    }
    open(&view, &root.join("one.csv"), true, cx);
    let start = left(cx);
    wheel(0., -400., cx);
    assert_eq!(left(cx), start);
    assert!(!shows(cx, "files-table-row-0"));
    wheel(-300., 0., cx);
    assert_eq!(left(cx), start - px(300.));
    open(&view, &root.join("two.csv"), true, cx);
    assert_eq!(left(cx), start);
    open(&view, &root.join("one.csv"), true, cx);
    assert_eq!(left(cx), start - px(300.));
}

/// Every page shows, whatever its shape: no image of it is larger than a
/// graphics card takes (16,384 a side), and each is as sharp as the screen.
#[cfg(any(windows, target_os = "macos"))]
#[gpui::test]
fn a_page_far_taller_than_wide_shows_sharp(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("pdf-tall", 1200., cx);
    let file = root.join("tall.pdf");
    std::fs::write(&file, pdf_pages::sample(&[(200, 14000)])).unwrap();
    open(&view, &file, false, cx);
    rest(cx);
    let width = bounds(cx, "files-pdf-page-0").unwrap().size.width * cx.update(|window, _| window.scale_factor());
    let images = view.read_with(cx, |view, cx| view.pdf_images(thread(), cx));
    assert!(!images.is_empty());
    for (across, down) in images {
        assert!(down <= 16_384, "{across} by {down}");
        assert_eq!(px(across as f32), width.round());
    }
}

/// A page is not drawn at each width the Panel's edge is dragged through: its
/// image stretches, and is drawn once when the width stands.
#[cfg(any(windows, target_os = "macos"))]
#[gpui::test]
fn a_pdf_is_drawn_again_once_its_width_stands(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("pdf-drag", 1200., cx);
    let file = root.join("page.pdf");
    std::fs::write(&file, pdf_pages::sample(&[(300, 400)])).unwrap();
    open(&view, &file, false, cx);
    rest(cx);
    let images = |cx: &mut VisualTestContext| view.read_with(cx, |view, cx| view.pdf_images(thread(), cx));
    let before = images(cx);
    for width in [1100., 1000., 900.] {
        cx.simulate_resize(size(px(width), px(900.)));
        cx.run_until_parked();
        assert_eq!(images(cx), before, "{width}");
    }
    for _ in 0..4 {
        tick(cx);
    }
    let page = bounds(cx, "files-pdf-page-0").unwrap().size.width * cx.update(|window, _| window.scale_factor());
    assert_eq!(images(cx).iter().map(|(across, _)| px(*across as f32)).collect::<Vec<_>>(), [page.round()]);
}

/// A PDF turned away from lets its pages' images go.
#[cfg(any(windows, target_os = "macos"))]
#[gpui::test]
fn only_the_pdf_last_drawn_holds_its_pages(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("pdf-held", 1200., cx);
    let held = |cx: &mut VisualTestContext| view.read_with(cx, |view, cx| view.pdf_images(thread(), cx).len());
    for (name, pages) in [("a.pdf", 3), ("b.pdf", 2), ("a.pdf", 3)] {
        let file = root.join(name);
        std::fs::write(&file, pdf_pages::sample(&vec![(300, 100); pages])).unwrap();
        open(&view, &file, true, cx);
        rest(cx);
        assert_eq!(held(cx), pages, "{name}");
    }
}

/// A PDF that wants a password is not called broken.
#[cfg(any(windows, target_os = "macos"))]
#[gpui::test]
fn a_pdf_with_a_password_says_so(cx: &mut TestAppContext) {
    let (view, _kept, root, cx) = files_window("pdf-locked", 1200., cx);
    let note = |name: &str, bytes: &[u8], cx: &mut VisualTestContext| {
        let file = root.join(name);
        std::fs::write(&file, bytes).unwrap();
        open(&view, &file, false, cx);
        cx.update(|window, _| window.debug_text("files-unshown")).unwrap()[0].clone()
    };
    assert_eq!(note("locked.pdf", include_bytes!("locked.pdf"), cx), "This PDF needs a password");
    assert_eq!(note("broken.pdf", b"%PDF-1.4\n", cx), "This PDF could not be read");
}

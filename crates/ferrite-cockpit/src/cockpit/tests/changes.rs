//! The Changes pane (`cockpit/tools/changes.rs`): the checkout's diff as
//! files with their hunks, its scope, its ⋯ menu, reviewed marks.
use super::*;
use crate::cockpit::context_menu::Submenu;
use crate::cockpit::panel::Opener;
use crate::cockpit::surfaces::SurfaceId;
use ferrite_tools::changes::{Diff, Sub as ChangesSub};

fn git(repo: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git").args(args).current_dir(repo).output().expect("git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A Thread whose checkout has `a.rs` edited and `b.rs` new since the commit.
fn window<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, ThreadKey, &'a mut gpui::VisualTestContext) {
    let (view, _fake, _repo, thread, cx) = window_with_agent(name, cx);
    (view, thread, cx)
}

fn window_with_agent<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, Fake, std::path::PathBuf, ThreadKey, &'a mut gpui::VisualTestContext) {
    let base = scratch(name);
    let repo = repo_in(&base);
    std::fs::write(repo.join("a.rs"), "one\ntwo\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "a"]);
    std::fs::write(repo.join("a.rs"), "one\n2\n").unwrap();
    std::fs::write(repo.join("b.rs"), "new\n").unwrap();
    let fake = Fake::default();
    let store = Store::open(base.join("store")).unwrap();
    let mut core = Cockpit::new(store, Box::new(fake.clone()));
    core.open(core.first_machine(), Provider::Claude, WorkspaceChoice::Main { checkout: repo.clone() }).unwrap();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1900.), px(900.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    (view, fake, repo, thread, cx)
}

/// Press the door and wait for the read to land.
fn opened(view: &Entity<CockpitView>, thread: ThreadKey, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| view.run_opener(thread, Opener::Changes, cx));
    wait_for_changes(view, thread, cx, |changes, diff| changes.files_read(diff).is_some());
}

#[gpui::test]
fn changes_follow_the_agents_edits_without_a_refresh(cx: &mut TestAppContext) {
    let (view, fake, repo, thread, cx) = window_with_agent("changes-follow", cx);
    opened(&view, thread, cx);
    assert_eq!(view.read_with(cx, |view, cx| view.tools.changes.read(cx).files_read(Diff::Changes(thread))), Some(2));
    std::fs::remove_file(repo.join("b.rs")).unwrap();
    agent_worked(&view, &fake, 0, cx);
    // macOS tells of the edit a moment after it, so a sweep may be what finds it.
    until_swept(cx, |cx| {
        view.read_with(cx, |view, cx| view.tools.changes.read(cx).files_read(Diff::Changes(thread))) == Some(1)
    });
}

/// With no agent at work: the operator edits a file, then commits in a
/// terminal, and the tab in view shows each.
#[gpui::test]
fn changes_follow_the_operators_edits_and_commits(cx: &mut TestAppContext) {
    let (view, _fake, repo, thread, cx) = window_with_agent("changes-operator", cx);
    opened(&view, thread, cx);
    assert!(!view.read_with(cx, |view, cx| view.tools.changes.read(cx).lists(thread, "c.rs")));
    std::fs::write(repo.join("c.rs"), "mine\n").unwrap();
    until_swept(cx, |cx| view.read_with(cx, |view, cx| view.tools.changes.read(cx).lists(thread, "c.rs")));
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "from a terminal"]);
    until_swept(cx, |cx| {
        view.read_with(cx, |view, cx| view.tools.changes.read(cx).files_read(Diff::Changes(thread))) == Some(0)
    });
}

/// The window's side of the Changes' menu: the scope picker opens it with
/// the scopes and the view's verbs, a row picked runs on the diff and
/// reads it again, and a file's `↗` opens it in Files. The
/// branch's own commit (`c.rs`) is in All changes and not in the
/// uncommitted ones, so the list says which scope was read.
#[gpui::test]
fn the_menus_hold_what_the_spec_names_and_a_scope_rereads(cx: &mut TestAppContext) {
    let (view, _fake, repo, thread, cx) = window_with_agent("changes-menus", cx);
    git(&repo, &["switch", "-qc", "work"]);
    std::fs::write(repo.join("c.rs"), "committed on the branch\n").unwrap();
    git(&repo, &["add", "c.rs"]);
    git(&repo, &["commit", "-q", "-m", "c"]);
    opened(&view, thread, cx);
    let listed = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            ["a.rs", "b.rs", "c.rs"].into_iter().filter(|path| view.tools.changes.read(cx).lists(thread, path)).collect::<Vec<_>>()
        })
    };
    assert_eq!(listed(&view, cx), ["a.rs", "b.rs"], "uncommitted: the worktree's edits");
    let names = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, _| {
            view.context_menu()
                .map(|menu| menu.rows.iter().flatten().map(|(item, _)| (item.label.to_string(), item.checked)).collect::<Vec<_>>())
        })
    };
    let press = |selector: &'static str, cx: &mut gpui::VisualTestContext| {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector}"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        tick(cx);
    };
    press("changes-scope", cx);
    assert_eq!(
        names(&view, cx).expect("the picker's menu is up"),
        [
            ("All changes".into(), false),
            ("Uncommitted changes".into(), true),
            ("Last turn".into(), false),
            ("Commits".into(), false),
            ("Compare against".into(), false),
            ("Hide whitespace changes".into(), false),
            ("Hide test files".into(), false),
        ]
    );
    // `Commits`, greyed in a menu opened while git is asked, takes its answer.
    until(cx, |cx| {
        view.read_with(cx, |view, _| !view.context_menu().unwrap().rows[3].as_ref().unwrap().0.disabled)
    });
    let (send, answer) = std::sync::mpsc::channel();
    send.send(Ok(Vec::new())).unwrap();
    view.update(cx, |view, cx| {
        view.tools.changes.update(cx, |changes, cx| changes.wait_commits(Diff::Changes(thread), Ok(answer), cx))
    });
    tick(cx);
    let row = cx.debug_bounds("context-menu-row-3").unwrap().center();
    cx.simulate_mouse_move(row, None, gpui::Modifiers::none());
    leap(cx, Duration::from_secs(1));
    assert!(cx.debug_bounds("context-submenu").is_none(), "a greyed row has no list to open");
    let says = cx.update(|window, _| window.debug_text("tooltip"));
    assert_eq!(says.unwrap(), ["No commits on this branch"]);
    press("changes-scope", cx);
    assert_eq!(names(&view, cx), None, "a second press shuts it");
    press("changes-scope", cx);
    let sub = |sub: ChangesSub, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.context_submenu_rows_for_test(MenuTarget::ChangesScope(Diff::Changes(thread)), Submenu::Changes(sub), cx)
        })
    };
    assert!(!sub(ChangesSub::Branches, cx).is_empty(), "the checkout's branches");
    until(cx, |cx| !sub(ChangesSub::Commits, cx).is_empty());
    press("context-menu-row-0", cx);
    assert_eq!(
        view.read_with(cx, |view, cx| view.tools.changes.read(cx).scope_label(Diff::Changes(thread))).as_deref(),
        Some("All changes")
    );
    wait_for_changes(&view, thread, cx, |changes, _| changes.lists(thread, "c.rs"));
    assert_eq!(listed(&view, cx), ["a.rs", "b.rs", "c.rs"], "all changes: the branch's commit too");
    assert!(cx.debug_bounds("changes-comparing").is_some(), "against the base, it says so");
    let run = |verb, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |view, cx| {
            view.tools.changes.update(cx, |changes, cx| changes.run_verb(Diff::Changes(thread), verb, cx))
        })
    };
    run(ferrite_tools::changes::Verb::Commit(0), cx);
    wait_for_changes(&view, thread, cx, |changes, diff| changes.files_read(diff) == Some(1));
    assert_eq!(listed(&view, cx), ["c.rs"], "the newest commit alone");
    run(ferrite_tools::changes::Verb::All, cx);
    wait_for_changes(&view, thread, cx, |changes, diff| changes.files_read(diff) == Some(3));
    let c = (0..3)
        .find(|at| {
            let head: &'static str = Box::leak(format!("diff-file-{at}").into_boxed_str());
            cx.update(|window, _| window.debug_text(head)).is_some_and(|text| text.iter().any(|text| text == "c.rs"))
        })
        .expect("c.rs is listed");
    hover_file(c, cx);
    press(Box::leak(format!("diff-open-{c}").into_boxed_str()), cx);
    assert_eq!(view.read_with(cx, |view, _| view.active_surface(thread)), Some(SurfaceId::Files), "it opens in Files");
    let shown = view.read_with(cx, |view, cx| view.tools.files.read(cx).active_path(thread));
    assert_eq!(shown.as_deref().and_then(|path| path.file_name()), Some(std::ffi::OsStr::new("c.rs")), "{shown:?}");
}

#[gpui::test]
fn the_stage_button_moves_a_file_into_and_out_of_the_index(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("changes-stage", cx);
    let repo = std::env::temp_dir().join(format!("ferrite-view-{}-changes-stage", std::process::id())).join("repo");
    opened(&view, thread, cx);
    let staged = |repo: &std::path::Path| {
        let out = std::process::Command::new("git").args(["diff", "--cached", "--name-only"]).current_dir(repo).output().unwrap();
        String::from_utf8_lossy(&out.stdout).lines().map(str::to_owned).collect::<Vec<_>>()
    };
    assert!(staged(&repo).is_empty());
    hover_file(0, cx);
    let button = cx.debug_bounds("diff-stage-0").expect("a stage button on the first file");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    until(cx, |_| !staged(&repo).is_empty());
    assert_eq!(staged(&repo), ["a.rs"]);
}

/// Read over a few seconds, the pointer still on the button, the press can
/// be taken back.
#[gpui::test]
fn the_stage_button_takes_a_second_press_where_the_pointer_rests(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("changes-stage-again", cx);
    let repo = repo_of("changes-stage-again");
    opened(&view, thread, cx);
    hover_file(0, cx);
    let button = cx.debug_bounds("diff-stage-0").expect("a stage button on the first file").center();
    let index = |repo: &std::path::Path| {
        let out = std::process::Command::new("git").args(["diff", "--cached", "--name-only"]).current_dir(repo).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    cx.simulate_click(button, gpui::Modifiers::none());
    until(cx, |_| index(&repo) == "a.rs");
    until(cx, |cx| {
        view.read_with(cx, |view, cx| {
            let diff = view.tools.changes.read(cx).view_for_test(Diff::Changes(thread)).unwrap().read(cx);
            diff.files().iter().any(|file| file.path() == "a.rs" && file.staged)
        })
    });
    leap(cx, Duration::from_secs(5));
    cx.simulate_click(button, gpui::Modifiers::none());
    until(cx, |_| index(&repo).is_empty());
}

fn repo_of(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("ferrite-view-{}-{name}", std::process::id())).join("repo")
}

/// Wait until the Changes read lands again after `press`.
fn reread(view: &Entity<CockpitView>, thread: ThreadKey, cx: &mut gpui::VisualTestContext) {
    wait_for_changes(view, thread, cx, |changes, diff| changes.files_read(diff).is_some());
}

fn wait_for_changes(
    view: &Entity<CockpitView>,
    thread: ThreadKey,
    cx: &mut gpui::VisualTestContext,
    ready: impl Fn(&ferrite_tools::changes::ChangesView, Diff) -> bool,
) {
    until(cx, |cx| view.read_with(cx, |view, cx| ready(view.tools.changes.read(cx), Diff::Changes(thread))));
}

#[gpui::test]
fn a_refused_stage_names_its_file_and_git_and_a_retry_stages_it(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("changes-locked", cx);
    let repo = repo_of("changes-locked");
    opened(&view, thread, cx);
    let lock = repo.join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    hover_file(0, cx);
    let button = cx.debug_bounds("diff-stage-0").unwrap();
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    view.update(cx, |view, cx| view.read_diff(Diff::Changes(thread), true, cx));
    wait_for_changes(&view, thread, cx, |changes, diff| changes.stage_failure_for_test(diff).is_some());
    assert!(cx.debug_bounds("changes-stage-failure").is_some(), "the refusal is shown");
    let said = view.read_with(cx, |view, cx| view.tools.changes.read(cx).stage_failure_for_test(Diff::Changes(thread))).unwrap();
    assert!(said.contains("a.rs") && said.contains("index.lock"), "{said}");
    std::fs::remove_file(&lock).unwrap();
    hover_file(0, cx);
    let button = cx.debug_bounds("diff-stage-0").unwrap();
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    wait_for_changes(&view, thread, cx, |changes, diff| changes.stage_failure_for_test(diff).is_none());
    assert!(cx.debug_bounds("changes-stage-failure").is_none(), "the retry cleared it");
    let out = std::process::Command::new("git").args(["diff", "--cached", "--name-only"]).current_dir(&repo).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "a.rs");
}

/// A Thread whose checkout has `files` files of twenty lines, each with
/// its every other line edited since the commit: each file is taller than
/// the window. The checkout comes back too.
fn window_of_files<'a>(
    name: &str,
    files: usize,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, ThreadKey, std::path::PathBuf, &'a mut gpui::VisualTestContext) {
    let base = scratch(name);
    let repo = repo_in(&base);
    let body = |file: usize, edited: bool| -> String {
        (0..20).map(|n| if edited && n % 2 == 0 { format!("edited {file} {n}\n") } else { format!("line {file} {n}\n") }).collect()
    };
    for file in 0..files {
        std::fs::write(repo.join(format!("f{file:03}.rs")), body(file, false)).unwrap();
    }
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "files"]);
    for file in 0..files {
        std::fs::write(repo.join(format!("f{file:03}.rs")), body(file, true)).unwrap();
    }
    let store = Store::open(base.join("store")).unwrap();
    let mut core = Cockpit::new(store, Box::new(Fake::default()));
    core.open(core.first_machine(), Provider::Claude, WorkspaceChoice::Main { checkout: repo.clone() }).unwrap();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1900.), px(900.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    (view, thread, repo, cx)
}

fn file_head(at: usize, cx: &mut gpui::VisualTestContext) -> Option<gpui::Bounds<gpui::Pixels>> {
    cx.debug_bounds(Box::leak(format!("diff-file-{at}").into_boxed_str()))
}

/// The pointer on file `at`'s row, which shows its doors.
fn hover_file(at: usize, cx: &mut gpui::VisualTestContext) {
    let head = file_head(at, cx).expect("its row");
    cx.simulate_mouse_move(head.center(), None, gpui::Modifiers::none());
    tick(cx);
}

fn scroll_down(by: f32, cx: &mut gpui::VisualTestContext) {
    let list = cx.debug_bounds("diff-scroll").expect("the list");
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: list.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-by))),
        ..Default::default()
    });
    cx.run_until_parked();
    tick(cx);
}

/// The first file whose head is in view below the list's top, and where.
fn first_head_in_view(files: usize, cx: &mut gpui::VisualTestContext) -> (usize, gpui::Pixels) {
    let top = cx.debug_bounds("diff-scroll").unwrap().top();
    (0..files)
        .find_map(|at| file_head(at, cx).filter(|head| head.top() >= top).map(|head| (at, head.top())))
        .expect("a head in view")
}

#[gpui::test]
fn a_refresh_keeps_the_place_in_the_list(cx: &mut TestAppContext) {
    let (view, thread, _repo, cx) = window_of_files("changes-refresh-place", 30, cx);
    opened(&view, thread, cx);
    scroll_down(2_000., cx);
    let (at, top) = first_head_in_view(30, cx);
    assert!(at > 0, "scrolled past the first file");
    view.update(cx, |view, cx| {
        view.tools.changes.update(cx, |changes, cx| {
            changes.run_verb(Diff::Changes(thread), ferrite_tools::changes::Verb::Refresh, cx)
        })
    });
    reread(&view, thread, cx);
    tick(cx);
    assert_eq!(first_head_in_view(30, cx), (at, top), "the same file at the same place");
    view.update(cx, |view, cx| view.read_diff(Diff::Changes(thread), true, cx));
    reread(&view, thread, cx);
    tick(cx);
    assert_eq!(first_head_in_view(30, cx), (at, top), "and through the agent's reread");
}

/// A Files tab's `Show changes`, pressed, brings its file into view
/// unfolded, though it is folded far down the list.
#[gpui::test]
fn show_changes_brings_a_file_far_down_the_list_into_view(cx: &mut TestAppContext) {
    let (view, thread, repo, cx) = window_of_files("changes-show", 30, cx);
    opened(&view, thread, cx);
    view.update(cx, |view, cx| view.open_in_files(thread, repo.join("f025.rs"), None, true, cx));
    tick(cx);
    assert!(cx.debug_bounds("changes").is_none(), "Files shows in the Panel");
    let link = cx.debug_bounds("files-show-changes").expect("f025.rs's tab offers Show changes");
    cx.simulate_click(link.center(), gpui::Modifiers::none());
    tick(cx);
    tick(cx);
    let list = cx.debug_bounds("diff-scroll").unwrap();
    let head = file_head(25, cx).expect("f025.rs is laid out");
    assert!(head.top() >= list.top() && head.bottom() <= list.bottom(), "its head is in view");
    assert!(cx.debug_bounds("diff-row-25-0").is_some(), "unfolded");
}

/// A press on a line keeps the keyboard in the diff, so a comment can be
/// written there; saved, it waits in the Thread's prompt.
#[gpui::test]
fn a_comment_on_a_changed_line_waits_in_the_threads_prompt(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("changes-comment", cx);
    opened(&view, thread, cx);
    let line = cx.debug_bounds("diff-row-0-1").expect("a line of the first file");
    cx.simulate_click(line.center(), gpui::Modifiers::none());
    tick(cx);
    let door = cx.debug_bounds("diff-add-comment").expect("the picked line's button");
    cx.simulate_click(door.center(), gpui::Modifiers::none());
    tick(cx);
    cx.simulate_input("keep this");
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(cx.debug_bounds("diff-comment").is_some(), "it hangs under its line");
    let waiting = view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).review_comments().len());
    assert_eq!(waiting, 1);
    cx.simulate_keystrokes("escape");
    tick(cx);
    cx.simulate_input("go");
    let prompt = view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).text().to_string());
    assert_eq!(prompt, "go", "Escape hands the keyboard back to the prompt");
}

/// A comment waits in the prompt while its file changes with no diff open
/// to show it: it is sent at the line it stands on by then.
#[gpui::test]
fn a_waiting_comment_follows_its_line_with_no_diff_shown(cx: &mut TestAppContext) {
    let (view, _fake, repo, thread, cx) = window_with_agent("changes-comment-follows", cx);
    opened(&view, thread, cx);
    let line = cx.debug_bounds("diff-row-0-2").expect("the edited line");
    cx.simulate_click(line.center(), gpui::Modifiers::none());
    tick(cx);
    cx.simulate_keystrokes("c");
    tick(cx);
    cx.simulate_input("keep this");
    cx.simulate_keystrokes("enter");
    tick(cx);
    let sent = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).prompt())
    };
    assert_eq!(sent(cx), "a.rs:2\n+2\nkeep this");
    view.update(cx, |view, cx| view.upsert_surface(thread, SurfaceId::Files, cx));
    tick(cx);
    assert!(cx.debug_bounds("changes").is_none(), "Files shows in the Panel");
    std::fs::write(repo.join("a.rs"), "zero\none\n2\n").unwrap();
    until_swept(cx, |cx| sent(cx) == "a.rs:3\n+2\nkeep this");
    std::fs::remove_file(repo.join("a.rs")).unwrap();
    until_swept(cx, |cx| sent(cx) == "a.rs (the quoted lines have since changed or gone)\n+2\nkeep this");
}

/// From the Changes tab ↓ goes into its lines, where the arrows walk.
#[gpui::test]
fn down_from_the_tab_goes_into_the_lines(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("changes-down", cx);
    opened(&view, thread, cx);
    cx.simulate_keystrokes("f6");
    tick(cx);
    assert!(super::panel_focus::focused_control(&view, cx).is_some(), "the keyboard is on the tab");
    let picked = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.tools.changes.read(cx).view_for_test(Diff::Changes(thread)).unwrap().read(cx).picked_lines()
        })
    };
    cx.simulate_keystrokes("down");
    tick(cx);
    assert_eq!(picked(cx), Some((1, 1)), "the first line");
    cx.simulate_keystrokes("down");
    tick(cx);
    assert_eq!(picked(cx), Some((2, 2)));
}

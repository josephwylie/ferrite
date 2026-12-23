//! `ChangesView` in a window of its own: what it draws, what it asks of
//! the window, and how it answers the window's calls.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use ferrite_core::changes::Snapshot;
use ferrite_reviewr::ferrite::FileSides;
use ferrite_reviewr::model::{ChangeKind, ChangedFile};
use ferrite_ui::testing::{click, mount, record, shows};
use gpui::{Bounds, Modifiers, ScrollDelta, ScrollWheelEvent, TestAppContext, VisualTestContext, Window};

use super::*;

#[test]
fn a_scope_says_what_it_reads() {
    assert_eq!(Scope::Uncommitted.read(), Reading::Changes(ReadScope::Uncommitted));
    assert_eq!(Scope::All.read(), Reading::Changes(ReadScope::All));
    assert_eq!(Scope::Against("dev".into()).read(), Reading::Changes(ReadScope::Against("dev".into())));
    assert_eq!(Scope::LastTurn.read(), Reading::Review(ReviewRead::LastTurn));
    let commit = Scope::Commit { sha: "abc".into(), subject: "fix: it".into() };
    assert_eq!(commit.read(), Reading::Review(ReviewRead::Commits(CommitPick::single("abc"))));
    assert_eq!(commit.label(), "fix: it");
}

fn thread() -> ThreadKey {
    ThreadKey::fixture(1, 7)
}

fn diff() -> Diff {
    Diff::Changes(thread())
}

/// Where the window reads the Thread's diff, as `Host` says it at first.
fn checkout() -> PathBuf {
    PathBuf::from("/work/app")
}

fn sides(path: &str, old: &str, new: &str) -> FileSides {
    FileSides {
        file: ChangedFile {
            path: path.into(),
            kind: ChangeKind::Modified,
            additions: 1,
            deletions: 1,
            previous_path: None,
            binary: false,
            old_size: 0,
            new_size: None,
        },
        sides: Ok((old.into(), new.into())),
    }
}

/// `sides` as git counts it: `added` lines in, `removed` out.
fn counted(mut sides: FileSides, added: u32, removed: u32) -> FileSides {
    sides.file.additions = added;
    sides.file.deletions = removed;
    sides
}

/// `a.rs` edited and `b.rs` new since the commit.
fn two_files() -> Vec<FileSides> {
    vec![
        counted(sides("a.rs", "one\ntwo\n", "one\n2\n"), 1, 1),
        counted(sides("b.rs", "", "new\nfile\n"), 2, 0),
    ]
}

fn snapshot(files: Vec<FileSides>) -> std::io::Result<Snapshot> {
    Ok(Snapshot { files, branches: Vec::new(), staged: Default::default(), revision: None })
}

/// Another Thread's Changes, read in a checkout of its own.
fn other() -> Diff {
    Diff::Changes(ThreadKey::fixture(1, 8))
}

/// `files` files of twenty lines, every other one edited: each taller than
/// the window.
fn tall_files(files: usize) -> Vec<FileSides> {
    let body = |file: usize, edited: bool| -> String {
        (0..20)
            .map(|n| if edited && n % 2 == 0 { format!("edited {file} {n}\n") } else { format!("line {file} {n}\n") })
            .collect()
    };
    (0..files).map(|file| sides(&format!("f{file:03}.rs"), &body(file, false), &body(file, true))).collect()
}

/// What the window keeps of Changes, as a test keeps it: where it reads
/// each diff and whether the scope picker's menu is up, drawing the Thread's diff as
/// the root does.
struct Host {
    changes: Entity<ChangesView>,
    roots: HashMap<Diff, PathBuf>,
    up: bool,
    composer: Entity<Composer>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let inputs = ChangesInputs {
            head: Some("feature".into()),
            default_branch: Some("main".into()),
            scope: MenuDoor::new(self.up, |_, _, _| {}),
            composer: Some(self.composer.clone()),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.changes.update(cx, |changes, cx| changes.pane(diff(), inputs, cx)))
    }
}

/// The Thread's Changes in a window of their own, made and not yet read.
fn open(cx: &mut TestAppContext) -> (Entity<Host>, Entity<ChangesView>, &mut VisualTestContext) {
    let (host, cx) = mount(cx, |_, cx| {
        let origin = Source::of(&cx.entity(), |host: &Host, diff: &Diff, _| {
            Some(Origin::new(host.roots.get(diff)?.clone(), None))
        });
        let changes = cx.new(|_| ChangesView::new(origin));
        cx.observe(&changes, |_, _, cx| cx.notify()).detach();
        let roots = HashMap::from([(diff(), checkout()), (other(), PathBuf::from("/work/other"))]);
        Host { changes, roots, up: false, composer: cx.new(Composer::new) }
    });
    cx.simulate_resize(gpui::size(px(900.), px(700.)));
    let changes = host.read_with(cx, |host, _| host.changes.clone());
    assert!(changes.update(cx, |changes, cx| changes.make(diff(), cx)), "made now");
    assert!(!changes.update(cx, |changes, cx| changes.make(diff(), cx)), "made once");
    (host, changes, cx)
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_millis(64));
        cx.run_until_parked();
    }
}

/// A read of the diff starts, and git's answer, read at `root`, lands.
fn answered_at(
    changes: &Entity<ChangesView>,
    root: PathBuf,
    files: Vec<FileSides>,
    branches: &[&str],
    cx: &mut VisualTestContext,
) {
    let (send, answer) = mpsc::channel();
    let branches = branches.iter().map(|branch| branch.to_string()).collect();
    send.send(Ok(Snapshot { files, branches, staged: Default::default(), revision: None })).unwrap();
    changes.update(cx, |changes, cx| {
        let (generation, _) = changes.begin_read(diff(), true, cx).expect("made");
        changes.wait_local(diff(), generation, Origin::new(root, None), Ok(answer), cx);
    });
    settle(cx);
}

fn read(changes: &Entity<ChangesView>, files: Vec<FileSides>, cx: &mut VisualTestContext) {
    answered_at(changes, checkout(), files, &["main", "dev"], cx);
}

fn files_read(changes: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<usize> {
    changes.read_with(cx, |changes, _| changes.files_read(diff()))
}

fn reviewed(changes: &Entity<ChangesView>, path: &str, cx: &mut VisualTestContext) -> bool {
    changes.read_with(cx, |changes, cx| changes.view_for_test(diff()).unwrap().read(cx).reviewed_for_test(path))
}

fn scope_label(changes: &Entity<ChangesView>, cx: &mut VisualTestContext) -> Option<String> {
    changes.read_with(cx, |changes, _| changes.scope_label(diff()))
}

fn bounds(selector: &str, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
    cx.update(|window, _| window.debug_bounds(selector))
}

fn file_head(at: usize, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    bounds(&format!("diff-file-{at}"), cx)
}

/// Which of the first `files` files the last frame laid out.
fn laid_out(files: usize, cx: &mut VisualTestContext) -> Vec<usize> {
    (0..files).filter(|&at| file_head(at, cx).is_some()).collect()
}

/// A press on a door of file `at`'s row, which shows them under the
/// pointer.
fn press_door(at: usize, door: &str, cx: &mut VisualTestContext) {
    let head = file_head(at, cx).expect("its head");
    cx.simulate_mouse_move(head.center(), None, Modifiers::none());
    settle(cx);
    click(cx, door);
}

/// A press on a file's head, clear of its buttons.
fn press_head(at: usize, cx: &mut VisualTestContext) {
    let head = file_head(at, cx).expect("its head");
    cx.simulate_click(gpui::point(head.left() + px(40.), head.center().y), Modifiers::none());
    settle(cx);
}

fn scroll(selector: &str, by: Point<Pixels>, cx: &mut VisualTestContext) {
    let at = bounds(selector, cx).unwrap_or_else(|| panic!("{selector}"));
    cx.simulate_event(ScrollWheelEvent { position: at.center(), delta: ScrollDelta::Pixels(by), ..Default::default() });
    settle(cx);
}

/// The first file whose head is in view below the list's top, and where.
fn first_head_in_view(files: usize, cx: &mut VisualTestContext) -> (usize, Pixels) {
    let top = bounds("diff-scroll", cx).unwrap().top();
    (0..files)
        .find_map(|at| file_head(at, cx).filter(|head| head.top() >= top).map(|head| (at, head.top())))
        .expect("a head in view")
}

/// What `selector` draws as text.
fn text(selector: &str, cx: &mut VisualTestContext) -> Vec<String> {
    let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
    let drawn = cx.update(|window, _| window.debug_text(selector));
    drawn.unwrap_or_default().iter().map(|text| text.to_string()).collect()
}

fn labels<V>(rows: Vec<Option<(menu::Item, V)>>) -> Vec<(String, bool)> {
    rows.into_iter().flatten().map(|(item, _)| (item.label.to_string(), item.checked)).collect()
}

#[gpui::test]
fn the_pane_lists_each_changed_file_with_its_hunks_and_stat(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    changes.update(cx, |changes, cx| changes.begin_read(diff(), false, cx));
    settle(cx);
    assert!(text("changes", cx).iter().any(|text| text == "Reading changes\u{2026}"), "drawn while it reads");
    assert_eq!(files_read(&changes, cx), None);
    read(&changes, two_files(), cx);
    assert_eq!(files_read(&changes, cx), Some(2));
    assert_eq!(scope_label(&changes, cx).as_deref(), Some("Uncommitted changes"));
    assert!(shows(cx, "diff-file-0") && shows(cx, "diff-file-1"));
    assert!(shows(cx, "diff-row-0-0"), "the first file open, its hunks under its head");
    assert!(!shows(cx, "diff-row-1-0"), "the rest folded");
    let edited = text("diff-file-0", cx);
    for said in ["a.rs", "+1", "\u{2212}1"] {
        assert!(edited.iter().any(|text| text == said), "a.rs says {said}: {edited:?}");
    }
    let new = text("diff-file-1", cx);
    assert!(new.iter().any(|text| text == "b.rs") && new.iter().any(|text| text == "+2"), "{new:?}");
    assert!(!new.iter().any(|text| text.starts_with('\u{2212}')), "nothing removed, no count of it: {new:?}");
}

#[gpui::test]
fn marking_reviewed_folds_the_file_and_a_press_on_its_head_opens_or_folds_it(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, two_files(), cx);
    assert!(!shows(cx, "diff-reviewed-0"), "a row's doors wait for the pointer");
    press_door(0, "diff-reviewed-0", cx);
    settle(cx);
    assert!(!shows(cx, "diff-row-0-0"), "reviewed folds it");
    assert!(reviewed(&changes, "a.rs", cx));
    press_head(1, cx);
    assert!(shows(cx, "diff-row-1-0"), "a press opens a folded file");
    press_head(1, cx);
    assert!(!shows(cx, "diff-row-1-0"), "and another folds it");
    let mut files = two_files();
    files.push(sides("c.rs", "", "new\n"));
    read(&changes, files, cx);
    assert!(!shows(cx, "diff-row-1-0"), "another read opens nothing by itself");
    assert!(!shows(cx, "diff-row-0-0"), "the reviewed one stays folded");
}

/// The row under the head: the scope picker at the left and the total at
/// the right; against a branch, what it compares under them. The view's
/// verbs are the picker's menu's, each doing its verb: Hide test files
/// leaves the tests out of the list.
#[gpui::test]
fn the_row_holds_the_scope_picker_and_the_total(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    let mut files = two_files();
    files.push(sides("tests/c.rs", "", "test\n"));
    read(&changes, files, cx);
    let heard = record(cx, &changes, ChangesEvent::clone);
    let bar = bounds("changes-toolbar", cx).expect("its row");
    let scope = bounds("changes-scope", cx).unwrap();
    assert_eq!(scope.size.height, px(theme::CTL_SM));
    assert_eq!(scope.left() - bar.left(), px(theme::S4), "the picker at the left");
    let total = bounds("changes-total", cx).expect("the total");
    assert!(total.right() < bounds("changes-split", cx).unwrap().left(), "the total before the buttons");
    let refresh = bounds("changes-refresh", cx).unwrap();
    assert_eq!(bar.right() - refresh.right(), px(theme::S4), "the buttons at the right");
    assert_eq!(text("changes-total", cx), ["+4 \u{2212}2"]);
    assert!(!shows(cx, "changes-comparing"), "uncommitted compares nothing");
    let menu = changes.read_with(cx, |changes, cx| labels(changes.menu_rows(diff(), cx)));
    let names: Vec<&str> = menu.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        names,
        [
            "All changes",
            "Uncommitted changes",
            "Last turn",
            "Commits",
            "Compare against",
            "Hide whitespace changes",
            "Hide test files",
        ]
    );
    assert_eq!(laid_out(3, cx), [0, 1, 2]);
    changes.update(cx, |changes, cx| changes.run_verb(diff(), Verb::ToggleTests, cx));
    settle(cx);
    assert_eq!(laid_out(3, cx), [0, 1], "tests/c.rs is left out");
    changes.update(cx, |changes, cx| changes.run_verb(diff(), Verb::CollapseAll, cx));
    settle(cx);
    assert!(!shows(cx, "diff-row-0-0") && !shows(cx, "diff-row-1-0"), "collapsed");
    changes.update(cx, |changes, cx| changes.run_verb(diff(), Verb::ExpandAll, cx));
    settle(cx);
    assert!(shows(cx, "diff-row-0-0"), "and expanded again");
    changes.update(cx, |changes, cx| changes.run_verb(diff(), Verb::Refresh, cx));
    assert_eq!(heard.take(), [ChangesEvent::Read { diff: diff(), keep_shown: true }]);
    changes.update(cx, |changes, cx| changes.run_verb(diff(), Verb::All, cx));
    assert_eq!(heard.take(), [ChangesEvent::Read { diff: diff(), keep_shown: false }], "a new scope reads again");
    read(&changes, two_files(), cx);
    let comparing = text("changes-comparing", cx);
    assert!(comparing.iter().any(|text| text == "Comparing feature against"), "it says so: {comparing:?}");
    assert!(comparing.iter().any(|text| text == "main"), "the window's base: {comparing:?}");
    assert!(shows(cx, "changes-base"), "the base is a dropdown");
}

/// The scope picker and the base dropdown each ask the window for their
/// menus.
#[gpui::test]
fn the_scope_picker_and_the_base_ask_the_window_for_their_menus(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, two_files(), cx);
    let heard = record(cx, &changes, ChangesEvent::clone);
    click(cx, "changes-scope");
    assert_eq!(heard.take(), [ChangesEvent::Scope { diff: diff() }]);
    changes.update(cx, |changes, cx| changes.run_verb(diff(), Verb::All, cx));
    read(&changes, two_files(), cx);
    heard.take();
    click(cx, "changes-base");
    assert!(matches!(heard.take()[..], [ChangesEvent::Base { diff: asked, .. }] if asked == diff()));
}

/// A file's stage button and its `↗` ask the window to stage it and to
/// open it in Files.
#[gpui::test]
fn a_files_buttons_ask_the_window_to_stage_and_open_it(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, two_files(), cx);
    let heard = record(cx, &changes, ChangesEvent::clone);
    press_door(0, "diff-stage-0", cx);
    assert_eq!(heard.take(), [ChangesEvent::Stage { diff: diff(), path: "a.rs".into(), stage: true }]);
    press_door(1, "diff-open-1", cx);
    assert_eq!(heard.take(), [ChangesEvent::Open { thread: thread(), path: "b.rs".into() }]);
    assert!(shows(cx, "diff-row-0-0"), "neither press folds the file");
}

/// A stage git refused names its file and git's word; the list is read
/// again, and Refresh clears the refusal.
#[gpui::test]
fn a_refused_stage_names_its_file_and_git_and_refresh_clears_it(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, two_files(), cx);
    let heard = record(cx, &changes, ChangesEvent::clone);
    let (send, outcome) = mpsc::channel();
    send.send(Err(std::io::Error::other("index.lock exists"))).unwrap();
    changes.update(cx, |changes, cx| {
        let generation = changes.begin_stage(diff()).expect("made");
        changes.wait_stage(diff(), generation, Origin::new(checkout(), None), "a.rs".into(), true, Ok(outcome), cx);
    });
    settle(cx);
    assert_eq!(heard.take(), [ChangesEvent::Read { diff: diff(), keep_shown: true }], "the list is read again");
    let said = changes.read_with(cx, |changes, _| changes.stage_failure_for_test(diff())).expect("the refusal");
    assert!(said.contains("a.rs") && said.contains("index.lock"), "{said}");
    read(&changes, two_files(), cx);
    let shown = text("changes-stage-failure", cx);
    assert!(shown.iter().any(|text| text == "Couldn't stage a.rs: index.lock exists"), "{shown:?}");
    changes.update(cx, |changes, cx| changes.run_verb(diff(), Verb::Refresh, cx));
    settle(cx);
    assert!(changes.read_with(cx, |changes, _| changes.stage_failure_for_test(diff())).is_none());
    assert!(!shows(cx, "changes-stage-failure"));
}

#[gpui::test]
fn an_empty_uncommitted_scope_offers_the_branch_diff(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, Vec::new(), cx);
    assert_eq!(files_read(&changes, cx), Some(0));
    let heard = record(cx, &changes, ChangesEvent::clone);
    click(cx, "changes-view-branch");
    assert_eq!(scope_label(&changes, cx).as_deref(), Some("All changes"));
    assert_eq!(heard.take(), [ChangesEvent::Read { diff: diff(), keep_shown: false }]);
    read(&changes, Vec::new(), cx);
    assert!(!shows(cx, "changes-view-branch"), "the whole branch offers nothing more");
}

/// The menus hold what the spec names, each ticking what stands, and a
/// branch picked from `Compare against ›` is the scope.
#[gpui::test]
fn the_menus_hold_what_the_spec_names_and_tick_what_stands(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, two_files(), cx);
    let menu = |cx: &mut VisualTestContext| changes.read_with(cx, |changes, cx| labels(changes.menu_rows(diff(), cx)));
    assert_eq!(
        menu(cx),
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
    let rows = changes.read_with(cx, |changes, cx| changes.menu_rows(diff(), cx));
    assert_eq!(rows[4].clone().map(|(_, row)| row), Some(Row::Sub(Sub::Branches)), "Compare against ›");
    let branches = changes.read_with(cx, |changes, _| changes.sub_rows(diff(), Sub::Branches));
    assert_eq!(
        branches.iter().map(|(item, verb)| (item.label.to_string(), *verb)).collect::<Vec<_>>(),
        [("main".into(), Verb::Compare(0)), ("dev".into(), Verb::Compare(1))]
    );
    changes.update(cx, |changes, cx| {
        changes.run_verb(diff(), Verb::Compare(1), cx);
        changes.run_verb(diff(), Verb::ToggleTests, cx);
    });
    assert_eq!(scope_label(&changes, cx).as_deref(), Some("Compared with dev"));
    let ticked = changes.read_with(cx, |changes, _| changes.sub_rows(diff(), Sub::Branches));
    assert_eq!(ticked.iter().map(|(item, _)| item.checked).collect::<Vec<_>>(), [false, true]);
    assert_eq!(menu(cx)[6], ("Hide test files".into(), true));
}

/// The row's buttons set the lines and read again; a commit has nothing to
/// stage, and is not asked after once it is read.
#[gpui::test]
fn the_rows_buttons_set_the_diff_and_read_it_again(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, two_files(), cx);
    let set = |cx: &mut VisualTestContext| {
        changes.read_with(cx, |changes, cx| {
            let view = changes.view_for_test(diff()).unwrap().read(cx);
            (view.splits(), view.wraps(), view.all_open())
        })
    };
    assert_eq!(set(cx), (false, true, false));
    for button in ["changes-split", "changes-wrap", "changes-fold"] {
        click(cx, button);
        settle(cx);
    }
    assert_eq!(set(cx), (true, false, true), "split, not wrapped, every file open");
    let heard = record(cx, &changes, ChangesEvent::clone);
    click(cx, "changes-refresh");
    assert_eq!(heard.take(), [ChangesEvent::Read { diff: diff(), keep_shown: true }]);

    let commit = CommitRow {
        sha: "abc".into(),
        subject: "fix: it".into(),
        time: 0,
        author: "sam".into(),
        refs: Vec::new(),
        merge: false,
    };
    let commits_row = |cx: &mut VisualTestContext| {
        let (row, _) = changes.read_with(cx, |changes, cx| changes.menu_rows(diff(), cx)[3].clone().unwrap());
        (row.disabled, row.why.map(String::from), row.checked)
    };
    let answer = |read: std::io::Result<Vec<CommitRow>>, cx: &mut VisualTestContext| {
        let (send, answer) = mpsc::channel();
        send.send(read).unwrap();
        changes.update(cx, |changes, cx| changes.wait_commits(diff(), Ok(answer), cx));
        settle(cx);
    };
    assert_eq!(commits_row(cx), (true, Some("Reading commits\u{2026}".into()), false));
    answer(Ok(Vec::new()), cx);
    assert_eq!(commits_row(cx), (true, Some("No commits on this branch".into()), false));
    answer(Err(std::io::Error::other("not a git repository")), cx);
    assert_eq!(commits_row(cx), (true, Some("Not a git repository".into()), false));
    answer(Ok(vec![commit]), cx);
    assert_eq!(commits_row(cx), (false, None, false));
    changes.update(cx, |changes, cx| {
        let rows = changes.sub_rows(diff(), Sub::Commits);
        assert_eq!(rows.iter().map(|(item, _)| item.label.to_string()).collect::<Vec<_>>(), ["fix: it"]);
        changes.run_verb(diff(), rows[0].1, cx);
        let (_, reading) = changes.begin_read(diff(), false, cx).unwrap();
        assert_eq!(reading, Reading::Review(ReviewRead::Commits(CommitPick::single("abc"))));
        let current: Vec<_> = changes.menu_rows(diff(), cx).into_iter().flatten().filter(|(row, _)| row.checked).collect();
        assert_eq!(current.iter().map(|(row, _)| row.label.as_ref()).collect::<Vec<_>>(), ["Commits"]);
    });
    read(&changes, two_files(), cx);
    press_head(0, cx);
    assert!(!shows(cx, "diff-stage-0"));
    changes.update(cx, |changes, cx| changes.at(diff(), "moved", cx));
    assert!(!changes.read_with(cx, |changes, _| changes.wants_look(diff())), "a commit stays as it is");
}

#[gpui::test]
fn a_reviewed_file_changed_afterwards_is_unreviewed_and_open_again(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, two_files(), cx);
    press_door(0, "diff-reviewed-0", cx);
    settle(cx);
    assert!(!shows(cx, "diff-row-0-0"), "reviewed folds it");
    read(&changes, two_files(), cx);
    assert!(!shows(cx, "diff-row-0-0"), "the same content stays reviewed");
    let mut files = two_files();
    files[0] = sides("a.rs", "one\ntwo\n", "one\nTWO\n");
    read(&changes, files, cx);
    assert!(shows(cx, "diff-row-0-0"), "other content shows its hunks again");
    assert!(!reviewed(&changes, "a.rs", cx));
}

#[gpui::test]
fn a_fold_keeps_the_place_in_the_list(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, tall_files(30), cx);
    changes.update(cx, |changes, cx| changes.run_verb(diff(), Verb::ExpandAll, cx));
    settle(cx);
    scroll("diff-scroll", gpui::point(px(0.), px(-2_000.)), cx);
    let (at, top) = first_head_in_view(30, cx);
    assert!(at > 0, "scrolled past the first file");
    press_head(at, cx);
    assert!(!shows(cx, &format!("diff-row-{at}-0")), "folded");
    assert_eq!(file_head(at, cx).map(|head| head.top()), Some(top), "the folded head stays put");
    assert!(file_head(at + 1, cx).is_some_and(|next| next.top() < top + px(60.)), "the next file comes up under it");
    read(&changes, tall_files(30), cx);
    assert_eq!(first_head_in_view(30, cx), (at, top), "a read again keeps the place");
}

/// Only the files in view are laid out: a diff six times the size lays out
/// the same files.
#[gpui::test]
fn the_list_lays_out_the_files_in_view_whatever_the_size_of_the_diff(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, tall_files(20), cx);
    let small = laid_out(20, cx);
    assert!(!small.is_empty() && small.len() < 20, "the window holds fewer than 20 files: {small:?}");
    read(&changes, tall_files(120), cx);
    assert_eq!(laid_out(120, cx), small, "the same files in view, the rest not laid out");
}

/// A file revealed (a Files tab's `Show changes`) comes into view, unfolded.
#[gpui::test]
fn a_file_revealed_far_down_the_list_comes_into_view_unfolded(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, tall_files(30), cx);
    assert!(!shows(cx, "diff-row-25-0"), "folded, as every file but the first");
    assert!(changes.read_with(cx, |changes, _| changes.lists(thread(), "f025.rs")));
    assert!(!changes.read_with(cx, |changes, _| changes.lists(thread(), "f031.rs")));
    changes.update(cx, |changes, cx| changes.reveal(diff(), "f025.rs", cx));
    settle(cx);
    let list = bounds("diff-scroll", cx).unwrap();
    let head = file_head(25, cx).expect("f025.rs is laid out");
    assert!(head.top() >= list.top() && head.bottom() <= list.bottom(), "its head is in view");
    assert!(shows(cx, "diff-row-25-0"), "unfolded");
}

/// An answer read where the window no longer reads the diff (the Thread
/// moved to another checkout meanwhile) is dropped, as is a late answer
/// for an older read.
#[gpui::test]
fn an_answer_from_elsewhere_or_from_an_older_read_is_dropped(cx: &mut TestAppContext) {
    let (host, changes, cx) = open(cx);
    assert!(changes.update(cx, |changes, cx| changes.make(other(), cx)));
    // Both diffs are read where the window reads them, and git takes its
    // time to answer.
    let held = |diff: Diff, root: PathBuf, cx: &mut VisualTestContext| {
        let (send, answer) = mpsc::channel();
        changes.update(cx, |changes, cx| {
            let (generation, _) = changes.begin_read(diff, true, cx).expect("made");
            changes.wait_local(diff, generation, Origin::new(root, None), Ok(answer), cx);
        });
        send
    };
    let this = held(diff(), checkout(), cx);
    let that = held(other(), PathBuf::from("/work/other"), cx);
    settle(cx);
    // Meanwhile the Thread moves to another checkout; the other does not.
    host.update(cx, |host, _| host.roots.insert(diff(), PathBuf::from("/work/moved")));
    this.send(snapshot(two_files())).unwrap();
    that.send(snapshot(two_files())).unwrap();
    settle(cx);
    assert_eq!(files_read(&changes, cx), None, "read at the old checkout: dropped");
    assert_eq!(
        changes.read_with(cx, |changes, _| changes.files_read(other())),
        Some(2),
        "the other diff is still read where it was asked: it lands"
    );
    answered_at(&changes, PathBuf::from("/work/moved"), two_files(), &[], cx);
    assert_eq!(files_read(&changes, cx), Some(2), "read where the window reads it now");
    let (send, older) = mpsc::channel();
    send.send(Ok(Snapshot { files: Vec::new(), branches: Vec::new(), staged: Default::default(), revision: None })).unwrap();
    changes.update(cx, |changes, cx| {
        let (generation, _) = changes.begin_read(diff(), true, cx).unwrap();
        changes.begin_read(diff(), true, cx).unwrap();
        changes.wait_local(diff(), generation, Origin::new(PathBuf::from("/work/moved"), None), Ok(older), cx);
    });
    settle(cx);
    assert_eq!(files_read(&changes, cx), Some(2), "an older read's answer is dropped, the list kept");
}

/// A checkout that stands where the last read found it is not read again;
/// one that moved is, once however often it is asked while the read is out.
#[gpui::test]
fn a_diff_is_read_again_only_when_its_checkout_moved(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, two_files(), cx);
    assert!(!changes.read_with(cx, |changes, _| changes.follows(diff())), "a Server that says no revision");
    let (send, answer) = mpsc::channel();
    send.send(Ok(Snapshot { files: two_files(), branches: Vec::new(), staged: Default::default(), revision: Some("1".into()) })).unwrap();
    changes.update(cx, |changes, cx| {
        let (generation, _) = changes.begin_read(diff(), true, cx).unwrap();
        assert!(!changes.wants_look(diff()), "a read is out");
        changes.wait_local(diff(), generation, Origin::new(checkout(), None), Ok(answer), cx);
    });
    settle(cx);
    let heard = record(cx, &changes, ChangesEvent::clone);
    let look = |revision: &str, cx: &mut VisualTestContext| {
        let (send, answer) = mpsc::channel();
        send.send(Ok(Some(revision.to_string()))).unwrap();
        changes.update(cx, |changes, cx| {
            assert!(changes.wants_look(diff()));
            changes.wait_look(diff(), Origin::new(checkout(), None), Ok(answer), cx);
            assert!(!changes.wants_look(diff()), "one look at a time");
        });
        settle(cx);
    };
    look("1", cx);
    assert_eq!(heard.take(), [], "nothing moved, nothing read");
    look("2", cx);
    assert_eq!(heard.take(), [ChangesEvent::Read { diff: diff(), keep_shown: true }]);
}

/// A checkout may answer that it moved with nothing changed in its diff.
#[gpui::test]
fn a_read_that_finds_the_same_diff_redraws_nothing(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, two_files(), cx);
    changes.update(cx, |changes, cx| changes.run_verb(diff(), Verb::CollapseAll, cx));
    settle(cx);
    let redraws = Rc::new(Cell::new(0));
    let _watch = cx.update(|_, cx| {
        let redraws = redraws.clone();
        cx.observe(&changes, move |_, _| redraws.set(redraws.get() + 1))
    });
    read(&changes, two_files(), cx);
    assert_eq!(redraws.get(), 0);
    assert!(!shows(cx, "panel-hunk-0-0"), "the files stay folded");
    read(&changes, vec![sides("a.rs", "one\n", "three\n")], cx);
    assert!(redraws.get() > 0, "another diff is drawn");
}

/// The window forgets the diffs of Threads it no longer keeps.
#[gpui::test]
fn a_thread_forgotten_takes_its_diffs(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    assert!(changes.read_with(cx, |changes, _| changes.holds(diff())));
    assert_eq!(changes.read_with(cx, |changes, _| changes.held(thread())), 1);
    changes.update(cx, |changes, _| changes.forget(|kept| kept != thread()));
    assert!(!changes.read_with(cx, |changes, _| changes.holds(diff())));
}

/// The agent takes back the last change while the operator writes a comment
/// on it: the words stay on screen beside `No changes`.
#[gpui::test]
fn a_comment_being_written_outlives_the_last_change(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    read(&changes, two_files(), cx);
    click(cx, "diff-row-0-0");
    click(cx, "diff-add-comment");
    settle(cx);
    cx.simulate_input("keep this");
    read(&changes, Vec::new(), cx);
    assert!(shows(cx, "diff-comment-field"));
    assert!(text("changes", cx).iter().any(|text| text == "No changes"));
    read(&changes, two_files(), cx);
    assert!(shows(cx, "diff-comment-field"), "and hangs in the diff once it is back");
}

/// A failure's words wrap in the pane, however long: a first read's, and a
/// refresh's over the diff it leaves up.
#[gpui::test]
fn a_failures_words_stay_in_the_pane(cx: &mut TestAppContext) {
    let (_, changes, cx) = open(cx);
    let why = "error connecting to the forge, check your connection. ".repeat(12);
    changes.update(cx, |changes, cx| {
        let (generation, _) = changes.begin_read(diff(), false, cx).expect("made");
        let refused = Err(std::io::Error::other(why.clone()));
        changes.wait_local(diff(), generation, Origin::new(checkout(), None), refused, cx);
    });
    settle(cx);
    let pane = bounds("changes", cx).unwrap();
    let note = bounds("changes-note", cx).unwrap();
    assert!(note.left() >= pane.left() && note.right() <= pane.right(), "{note:?} in {pane:?}");
    assert!(note.size.height > px(theme::LH_TX), "on more lines than one");
    read(&changes, two_files(), cx);
    changes.update(cx, |changes, cx| {
        let (generation, _) = changes.begin_read(diff(), true, cx).expect("made");
        let refused = Err(std::io::Error::other(why.clone()));
        changes.wait_files(diff(), generation, Origin::new(checkout(), None), refused, cx);
    });
    settle(cx);
    let failure = bounds("pr-code-refresh-failure", cx).unwrap();
    assert!(failure.right() <= pane.right() && failure.size.height > px(2. * theme::LH_TX), "{failure:?}");
    assert!(shows(cx, "diff-file-0"), "over the diff");
}

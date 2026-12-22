//! The diff view in a window of its own.

use ferrite_core::settings::ReadingSize;
use ferrite_reviewr::ferrite::FileSides;
use ferrite_reviewr::model::{ChangeKind, ChangedFile};
use ferrite_ui::testing::{click, mount, record, shows};
use gpui::{div, Bounds, HighlightStyle, Modifiers, ScrollDelta, ScrollWheelEvent, TestAppContext, VisualTestContext};

use super::*;

pub(super) fn sides(path: &str, old: &str, new: &str) -> FileSides {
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

/// `a.rs` with a line edited over an unchanged one, `b.rs` the same.
fn two_files() -> Vec<FileSides> {
    vec![
        sides("src/a.rs", "let a = 1;\na\n", "let a = 2;\na\n"),
        sides("src/b.rs", "let b = 1;\nb\n", "let b = 2;\nb\n"),
    ]
}

struct Host(Entity<DiffView>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        keyed(div(), &self.0, cx).size_full().child(self.0.clone())
    }
}

/// A diff of `files` in a window, with a prompt for its comments.
fn open(files: Vec<FileSides>, cx: &mut TestAppContext) -> (Entity<DiffView>, &mut VisualTestContext) {
    let (host, cx) = mount(cx, |_, cx| {
        let composer = cx.new(Composer::new);
        Host(cx.new(|cx| {
            let mut diff = DiffView::new(ReadingSize::STANDARD, Doors { stage: true, open: true }, cx);
            diff.set_composer(Some(composer));
            diff
        }))
    });
    cx.simulate_resize(gpui::size(px(900.), px(700.)));
    let diff = host.read_with(cx, |host, _| host.0.clone());
    show(&diff, files, cx);
    (diff, cx)
}

fn show(diff: &Entity<DiffView>, files: Vec<FileSides>, cx: &mut VisualTestContext) {
    let files = files.into_iter().map(|sides| Arc::new(DiffFile::of(sides, false))).collect();
    diff.update(cx, |diff, cx| diff.show(files, Rev::Worktree, cx));
    cx.run_until_parked();
}

fn bounds(selector: &str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector}"))
}

fn press(selector: &str, cx: &mut VisualTestContext) {
    let at = bounds(selector, cx);
    cx.simulate_click(gpui::point(at.left() + px(40.), at.center().y), Modifiers::none());
    cx.run_until_parked();
}

fn picked(diff: &Entity<DiffView>, cx: &mut VisualTestContext) -> Option<(usize, usize)> {
    diff.read_with(cx, |diff, _| diff.picked_lines())
}

fn lines(diff: &Entity<DiffView>, cx: &mut VisualTestContext) -> usize {
    diff.read_with(cx, |diff, _| diff.line_count())
}

/// `n` lines, their tenth from the end edited in the second.
fn long(n: usize) -> (String, String) {
    let old: String = (1..=n).map(|n| format!("line {n}\n")).collect();
    let new = old.replace(&format!("line {}\n", n - 10), "edited\n");
    (old, new)
}

/// A file's row opens and folds it; a press dragged over the rows stretches
/// the pick, held inside the file it began in; a press alone picks one row.
#[gpui::test]
fn a_drag_stretches_the_pick_within_its_file(cx: &mut TestAppContext) {
    let (diff, cx) = open(two_files(), cx);
    assert_eq!(lines(&diff, cx), 5, "the first file open, the second folded");
    press("diff-file-1", cx);
    assert_eq!(lines(&diff, cx), 8, "a press opens it");
    let none = Modifiers::none();
    let (from, over) = (bounds("diff-row-0-0", cx).center(), bounds("diff-row-0-1", cx).center());
    let past = bounds("diff-row-1-0", cx).center();
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    cx.simulate_mouse_move(over, MouseButton::Left, none);
    assert_eq!(picked(&diff, cx), Some((1, 2)));
    cx.simulate_mouse_move(past, MouseButton::Left, none);
    cx.simulate_mouse_up(past, MouseButton::Left, none);
    cx.run_until_parked();
    assert_eq!(picked(&diff, cx), Some((1, 3)), "held at the file's last row");
    assert!(bounds("diff-row-0-2", cx).contains(&bounds("diff-add-comment", cx).center()));
    cx.simulate_click(over, none);
    assert_eq!(picked(&diff, cx), Some((2, 2)), "a press picks one row");
}

/// Three unchanged lines stand by a change and the rest fold; a press on the
/// fold opens it in place, and a later read leaves it open.
#[gpui::test]
fn a_fold_opens_in_place_and_stays_open(cx: &mut TestAppContext) {
    let (old, new) = long(40);
    let (diff, cx) = open(vec![sides("notes.txt", &old, &new)], cx);
    // The file, two folds, the edit's two rows and three lines either side.
    assert_eq!(lines(&diff, cx), 1 + 2 + 2 + 6);
    press("diff-row-0-0", cx);
    assert_eq!(lines(&diff, cx), 1 + 26 + 1 + 2 + 6, "26 lines in the first fold's place");
    show(&diff, vec![sides("notes.txt", &old, &new.replace("line 40\n", "last\n"))], cx);
    assert!(lines(&diff, cx) > 1 + 26, "still open once read again");
}

/// A read again keeps the line in view in its place, whatever came in above
/// it, and the pick on its line.
#[gpui::test]
fn a_read_keeps_the_line_in_view(cx: &mut TestAppContext) {
    let body = |edit: &str| (0..200).map(|n| format!("{edit}{n}\n")).collect::<String>();
    let (diff, cx) = open(vec![sides("b.rs", "", &body("line "))], cx);
    let list = bounds("diff-scroll", cx);
    cx.simulate_event(ScrollWheelEvent {
        position: list.center(),
        delta: ScrollDelta::Pixels(gpui::point(px(0.), px(-1_000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    let row = bounds("diff-row-0-60", cx);
    press("diff-row-0-60", cx);
    show(&diff, vec![sides("a.rs", "x\n", "y\n"), sides("b.rs", "", &body("line "))], cx);
    assert_eq!(bounds("diff-row-1-60", cx).top(), row.top(), "the same line at the same place");
    assert_eq!(diff.read_with(cx, |diff, _| diff.picked_text()), Some("line 60".into()));
}

/// Only the lines in view are laid out, however long the file.
#[gpui::test]
fn a_long_file_lays_out_only_the_lines_in_view(cx: &mut TestAppContext) {
    let body: String = (0..20_000).map(|n| format!("line {n}\n")).collect();
    let (diff, cx) = open(vec![sides("a.rs", "", &body)], cx);
    assert_eq!(lines(&diff, cx), 20_001);
    let drawn = (0..20_000).take_while(|n| shows(cx, Box::leak(format!("diff-row-0-{n}").into_boxed_str()))).count();
    assert!((30..100).contains(&drawn), "{drawn} rows laid out");
    diff.update(cx, |diff, cx| diff.reveal("a.rs", Some(20_000), cx));
    cx.run_until_parked();
    assert!(shows(cx, "diff-row-0-19999"), "its last line is reached");
}

/// Unwrapped, a long line keeps to one row and scrolls sideways to its
/// tail; wrapped, it takes as many rows as it needs.
#[gpui::test]
fn an_unwrapped_line_scrolls_sideways_to_its_tail(cx: &mut TestAppContext) {
    let wide = "abcdefghij".repeat(60);
    let (diff, cx) = open(vec![sides("a.rs", "one\n", &format!("one\n{wide}\n"))], cx);
    assert!(bounds("diff-row-0-1", cx).size.height > px(LH_DIFF), "wrapped");
    diff.update(cx, |diff, cx| diff.toggle_wrap(cx));
    cx.run_until_parked();
    assert_eq!(bounds("diff-row-0-1", cx).size.height, px(LH_DIFF), "one row");
    let list = bounds("diff-scroll", cx);
    let wheel = |by: f32, cx: &mut VisualTestContext| {
        cx.simulate_event(ScrollWheelEvent {
            position: list.center(),
            delta: ScrollDelta::Pixels(gpui::point(px(by), px(0.))),
            ..Default::default()
        });
        diff.read_with(cx, |diff, _| diff.sideways)
    };
    assert_eq!(wheel(-100., cx), 100.);
    let most = wheel(-50_000., cx);
    let (cell, left) = diff.read_with(cx, |diff, _| (diff.grid.cell(), diff.code_left()));
    let tail = left + 600. * cell - most;
    assert!((tail - (f32::from(list.size.width) - S6)).abs() < 1., "its tail stands at the edge: {tail}");
    assert_eq!(wheel(50_000., cx), 0.);
}

#[gpui::test]
fn a_file_marked_reviewed_folds_until_its_content_changes(cx: &mut TestAppContext) {
    let (diff, cx) = open(two_files(), cx);
    let heard = record(cx, &diff, DiffEvent::clone);
    let hover = |at: usize, cx: &mut VisualTestContext| {
        let row = bounds(&format!("diff-file-{at}"), cx);
        cx.simulate_mouse_move(row.center(), None, Modifiers::none());
        for _ in 0..3 {
            cx.executor().advance_clock(std::time::Duration::from_millis(64));
            cx.run_until_parked();
        }
    };
    hover(1, cx);
    assert!(!shows(cx, "diff-reviewed-0"), "a row's doors wait for the pointer");
    hover(0, cx);
    click(cx, "diff-stage-0");
    click(cx, "diff-open-0");
    assert_eq!(
        heard.take(),
        [
            DiffEvent::Stage { path: "src/a.rs".into(), stage: true },
            DiffEvent::Open { path: "src/a.rs".into() }
        ]
    );
    click(cx, "diff-reviewed-0");
    cx.run_until_parked();
    assert!(!shows(cx, "diff-row-0-0"), "reviewed folds it");
    show(&diff, two_files(), cx);
    assert!(!shows(cx, "diff-row-0-0"), "the same content stays reviewed");
    assert!(!shows(cx, "diff-row-1-0"), "and nothing else moves");
    let mut files = two_files();
    files.push(sides("src/c.rs", "", "c\n"));
    show(&diff, files, cx);
    assert!(shows(cx, "diff-row-1-0"), "another diff with none open opens the first not reviewed");
    let mut files = two_files();
    files[0] = sides("src/a.rs", "let a = 1;\na\n", "let a = 3;\na\n");
    show(&diff, files, cx);
    assert!(shows(cx, "diff-row-0-0"), "other content shows its lines again");
    assert!(!diff.read_with(cx, |diff, _| diff.reviewed_for_test("src/a.rs")));
}

/// ⌘F finds in the rows and steps between occurrences.
#[gpui::test]
fn find_steps_through_the_rows(cx: &mut TestAppContext) {
    let (diff, cx) = open(two_files(), cx);
    diff.update_in(cx, |diff, window, cx| diff.open_find(window, cx));
    cx.simulate_input("let");
    cx.run_until_parked();
    let count = |cx: &mut VisualTestContext| diff.read_with(cx, |diff, _| diff.find_count());
    assert_eq!(count(cx), Some("1 of 2".into()));
    diff.update(cx, |diff, cx| diff.step_find(true, cx));
    assert_eq!(count(cx), Some("2 of 2".into()));
}

/// The gutter holds a long file's numbers in every file shown.
#[gpui::test]
fn long_files_widen_the_gutter(cx: &mut TestAppContext) {
    let (diff, cx) = open(two_files(), cx);
    let digits = |cx: &mut VisualTestContext| diff.read_with(cx, |diff, _| diff.gutter);
    assert_eq!(digits(cx), GUTTER_DIGITS);
    let (old, new) = long(10_004);
    let mut files = two_files();
    files.push(sides("notes.txt", &old, &new));
    show(&diff, files, cx);
    assert_eq!(digits(cx), 5, "a folded file's lines counted");
}

/// A line's indent becomes padding, and its runs follow its code; a run
/// over the indent alone goes.
#[test]
fn a_line_hangs_at_its_indent() {
    let style = HighlightStyle::default();
    let (cells, code, runs) = rows::hang("\t  let x = 1;", vec![(0..2, style), (3..6, style), (1..9, style)]);
    assert_eq!(cells, 6);
    assert_eq!(code, "let x = 1;");
    let ranges: Vec<_> = runs.into_iter().map(|(range, _)| range).collect();
    assert_eq!(ranges, vec![0..3, 0..6]);
}

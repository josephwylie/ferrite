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
    assert!(!shows(cx, "diff-row-1-0"), "another read opens nothing by itself");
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

/// Split, a changed line stands beside what it replaced, what one side
/// lacks is blank there, and an unchanged line is on both.
#[gpui::test]
fn split_sets_the_old_side_beside_the_new(cx: &mut TestAppContext) {
    let (diff, cx) = open(vec![sides("a.rs", "a\nb\nc\n", "a\nB\nmore\nc\n")], cx);
    let count = lines(&diff, cx);
    diff.update(cx, |diff, cx| diff.toggle_split(cx));
    cx.run_until_parked();
    assert_eq!(lines(&diff, cx), count, "the same lines to walk and pick");
    let middle = bounds("diff-scroll", cx).center().x;
    // a / b / B / more / c, in the file's order.
    let (removed, added) = (bounds("diff-old-0-1", cx), bounds("diff-row-0-2", cx));
    assert_eq!(removed.top(), added.top(), "b beside B");
    assert!(removed.right() <= middle && added.left() >= middle);
    assert_eq!(bounds("diff-row-0-3", cx).top(), added.bottom(), "more under it, alone");
    assert!(!shows(cx, "diff-old-0-3"));
    assert_eq!(bounds("diff-old-0-4", cx).top(), bounds("diff-row-0-4", cx).top(), "c on both");
    press("diff-old-0-1", cx);
    assert_eq!(picked(&diff, cx), Some((2, 2)));
    assert!(shows(cx, "diff-add-comment"), "a removed line takes a comment");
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

/// `n` numbered lines with a brace after each, so many lines read the same.
fn blocks(from: usize, to: usize) -> String {
    (from..=to).map(|n| format!("fn f{n}() {{\n}}\n")).collect()
}

/// The place in its file of the row that reads `text`, `after` rows on.
fn row_after(diff: &Entity<DiffView>, text: &str, after: usize, cx: &mut VisualTestContext) -> String {
    diff.read_with(cx, |diff, _| {
        let at = (0..diff.lines.len())
            .find(|at| diff.row_of(*at).is_some_and(|row| row.text() == text))
            .unwrap_or_else(|| panic!("no row reads {text}"));
        let file = diff.lines[at].file();
        format!("diff-row-{file}-{}", at + after - diff.file_lines[file].unwrap() - 1)
    })
}

/// Whether `card` hangs right under `above`.
fn hangs_under(card: &str, above: &str, cx: &mut VisualTestContext) -> bool {
    let gap = bounds(card, cx).top() - bounds(above, cx).bottom();
    px(0.) <= gap && gap <= px(S4)
}

/// `words` typed in a field opened on the row at `selector`.
fn write(diff: &Entity<DiffView>, selector: &str, words: &str, cx: &mut VisualTestContext) {
    press(selector, cx);
    diff.update_in(cx, |diff, window, cx| diff.act_on_pick(window, cx));
    cx.run_until_parked();
    cx.simulate_input(words);
    cx.run_until_parked();
}

/// The comments in the prompt: where, on what, saying what.
fn said(diff: &Entity<DiffView>, cx: &mut VisualTestContext) -> Vec<(String, String, String)> {
    diff.read_with(cx, |diff, cx| {
        let composer = diff.composer().unwrap().read(cx);
        composer.review_comments().iter().map(|it| (it.location(), it.lines.clone(), it.text.clone())).collect()
    })
}

fn save(diff: &Entity<DiffView>, cx: &mut VisualTestContext) {
    diff.update_in(cx, |diff, window, cx| diff.save(window, cx));
    cx.run_until_parked();
}

/// Lines come in above a comment being written: its field stays under the
/// lines it was opened on, with its words, and says them of those lines.
#[gpui::test]
fn a_comment_being_written_stays_on_its_lines(cx: &mut TestAppContext) {
    let (diff, cx) = open(vec![sides("a.rs", "", &blocks(1, 12))], cx);
    let brace = row_after(&diff, "fn f8() {", 1, cx);
    write(&diff, &brace, "why?", cx);
    assert!(hangs_under("diff-comment-field", &brace, cx));
    show(&diff, vec![sides("a.rs", "", &(blocks(20, 22) + &blocks(1, 12)))], cx);
    let brace = row_after(&diff, "fn f8() {", 1, cx);
    assert!(hangs_under("diff-comment-field", &brace, cx), "under the brace it was opened on");
    cx.simulate_input(" really");
    save(&diff, cx);
    assert_eq!(said(&diff, cx), [("a.rs:22".into(), "+}".into(), "why? really".into())]);
    assert!(hangs_under("diff-comment", &brace, cx), "and once saved it hangs there too");
}

/// The lines a comment is written on go, then their file: its field stays
/// in view with its words, until it is saved.
#[gpui::test]
fn a_comment_being_written_outlives_its_lines(cx: &mut TestAppContext) {
    let (diff, cx) = open(vec![sides("a.rs", "", &blocks(1, 3)), sides("b.rs", "", "b\n")], cx);
    let head = row_after(&diff, "fn f2() {", 0, cx);
    write(&diff, &head, "keep", cx);
    show(&diff, vec![sides("a.rs", "", &(blocks(1, 1) + "}\n" + &blocks(3, 3))), sides("b.rs", "", "b\n")], cx);
    assert!(hangs_under("diff-comment-field", "diff-row-0-1", cx), "under what stood above them");
    show(&diff, vec![sides("b.rs", "", "b\n")], cx);
    assert!(shows(cx, "diff-comment-field"), "their file gone");
    cx.simulate_input(" me");
    show(&diff, Vec::new(), cx);
    assert!(shows(cx, "diff-comment-field"), "nothing changed any more");
    save(&diff, cx);
    let place = "a.rs, after line 2 (the quoted lines have since changed or gone)";
    assert_eq!(said(&diff, cx), [(place.into(), "+fn f2() {".into(), "keep me".into())]);
    assert!(!shows(cx, "diff-comment-field"));
}

/// Whatever is folded, opened or hidden meanwhile, a comment being written
/// keeps its field, its words and its lines.
#[gpui::test]
fn a_comment_being_written_outlives_the_folds(cx: &mut TestAppContext) {
    let (old, new) = long(40);
    let (diff, cx) = open(vec![sides("notes.txt", &old, &new), sides("b.rs", "", "b\n")], cx);
    let edited = row_after(&diff, "edited", 0, cx);
    write(&diff, &edited, "why?", cx);
    press("diff-file-1", cx);
    let edited = row_after(&diff, "edited", 0, cx);
    assert!(hangs_under("diff-comment-field", &edited, cx), "another file opened");
    press("diff-row-0-0", cx);
    let edited = row_after(&diff, "edited", 0, cx);
    diff.update(cx, |diff, cx| diff.toggle_whitespace(cx));
    cx.run_until_parked();
    assert!(hangs_under("diff-comment-field", &edited, cx), "a fold opened, whitespace hidden");
    press("diff-file-0", cx);
    assert!(hangs_under("diff-comment-field", "diff-file-0", cx), "its own file folded");
    save(&diff, cx);
    assert_eq!(said(&diff, cx), [("notes.txt:30".into(), "+edited".into(), "why?".into())]);
}

/// Other lines picked while a comment is written neither move its field nor
/// change what it is about, and asking for another keeps the words.
#[gpui::test]
fn another_pick_leaves_the_comment_being_written(cx: &mut TestAppContext) {
    let (diff, cx) = open(vec![sides("a.rs", "", &blocks(1, 3))], cx);
    write(&diff, "diff-row-0-0", "first", cx);
    press("diff-row-0-4", cx);
    assert!(hangs_under("diff-comment-field", "diff-row-0-0", cx));
    diff.update_in(cx, |diff, window, cx| diff.act_on_pick(window, cx));
    cx.run_until_parked();
    cx.simulate_input(" words");
    save(&diff, cx);
    assert_eq!(said(&diff, cx), [("a.rs:1".into(), "+fn f1() {".into(), "first words".into())]);
}

/// Every file folded, a later read leaves them so; a diff read anew opens
/// its first.
#[gpui::test]
fn a_folded_file_stays_folded_when_another_changes(cx: &mut TestAppContext) {
    let (diff, cx) = open(two_files(), cx);
    press("diff-file-0", cx);
    let mut files = two_files();
    files[1] = sides("src/b.rs", "let b = 1;\nb\n", "let b = 3;\nb\n");
    show(&diff, files, cx);
    assert!(!shows(cx, "diff-row-0-0") && !shows(cx, "diff-row-1-0"));
    diff.update(cx, |diff, cx| diff.clear(cx));
    show(&diff, two_files(), cx);
    assert!(shows(cx, "diff-row-0-0"));
}

/// The pick follows its lines, and is let go once one of its ends is gone.
#[gpui::test]
fn the_pick_follows_its_lines(cx: &mut TestAppContext) {
    let (diff, cx) = open(vec![sides("a.rs", "", &blocks(1, 6))], cx);
    let text = |cx: &mut VisualTestContext| diff.read_with(cx, |diff, _| diff.picked_text());
    press("diff-row-0-6", cx);
    assert_eq!(text(cx).as_deref(), Some("fn f4() {"));
    show(&diff, vec![sides("a.rs", "", &(blocks(20, 22) + &blocks(1, 6)))], cx);
    assert_eq!(text(cx).as_deref(), Some("fn f4() {"));
    show(&diff, vec![sides("a.rs", "", &(blocks(20, 22) + &blocks(1, 3)))], cx);
    assert_eq!(text(cx), None, "never other code");
    show(&diff, vec![sides("a.rs", "one\ntwo\nthree\n", "two\n")], cx);
    press("diff-row-0-0", cx);
    assert_eq!(text(cx).as_deref(), Some("one"));
    show(&diff, vec![sides("a.rs", "two\nthree\n", "two\n")], cx);
    assert_eq!(text(cx), None, "not the next line removed");
}

/// A comment's `×`, and its field's, stand at the middle of the first line.
#[gpui::test]
fn a_comments_doors_stand_on_its_first_line(cx: &mut TestAppContext) {
    let (diff, cx) = open(two_files(), cx);
    let off = |card: &str, door: &str, cx: &mut VisualTestContext| {
        let first_line = bounds(card, cx).top() + px(LH_COMMENT / 2.);
        f32::from(bounds(door, cx).center().y - first_line).abs()
    };
    write(&diff, "diff-row-0-1", "why?", cx);
    assert!(off("diff-comment-field", "diff-comment-cancel", cx) < 0.5);
    assert!(off("diff-comment-field", "diff-comment-save", cx) < 0.5);
    save(&diff, cx);
    assert!(off("diff-comment", "diff-uncomment", cx) < 0.5);
}

/// Functions `from` to `to`, each four lines, the third the same in all.
fn twins(from: usize, to: usize) -> String {
    (from..=to).map(|n| format!("fn step_{n}() {{\n    let n = {n};\n    return retry(n);\n}}\n")).collect()
}

/// What the agent is given of the prompt.
fn sent(diff: &Entity<DiffView>, cx: &mut VisualTestContext) -> String {
    diff.read_with(cx, |diff, cx| diff.composer().unwrap().read(cx).prompt())
}

/// A saved comment is sent at the line it is drawn under, which reads the
/// same as seven others.
#[gpui::test]
fn a_comment_is_sent_at_the_line_it_is_drawn_under(cx: &mut TestAppContext) {
    let (diff, cx) = open(vec![sides("twins.rs", "", &twins(1, 8))], cx);
    let line = row_after(&diff, "fn step_4() {", 2, cx);
    write(&diff, &line, "Use n + 1 here", cx);
    save(&diff, cx);
    assert_eq!(sent(&diff, cx), "twins.rs:15\n+    return retry(n);\nUse n + 1 here");
    show(&diff, vec![sides("twins.rs", "", &(twins(0, 0) + &twins(1, 8)))], cx);
    let line = row_after(&diff, "fn step_4() {", 2, cx);
    assert!(hangs_under("diff-comment", &line, cx));
    assert_eq!(sent(&diff, cx), "twins.rs:19\n+    return retry(n);\nUse n + 1 here");
}

/// A comment whose lines were edited says so, and names the line they come
/// after instead of one of theirs; back as they were, it names them again.
#[gpui::test]
fn a_comment_whose_lines_changed_is_sent_saying_so(cx: &mut TestAppContext) {
    let (diff, cx) = open(vec![sides("twins.rs", "", &twins(1, 8))], cx);
    let from = row_after(&diff, "fn step_4() {", 1, cx);
    write(&diff, &from, "one", cx);
    save(&diff, cx);
    press(&row_after(&diff, "fn step_6() {", 1, cx), cx);
    diff.update(cx, |diff, cx| diff.step(true, true, cx));
    diff.update_in(cx, |diff, window, cx| diff.act_on_pick(window, cx));
    cx.run_until_parked();
    cx.simulate_input("two");
    save(&diff, cx);
    assert_eq!(
        sent(&diff, cx),
        "twins.rs:14\n+    let n = 4;\none\n\ntwins.rs:22-23\n+    let n = 6;\n+    return retry(n);\ntwo"
    );
    let edited = twins(1, 8).replace("n = 4;", "n = 40;").replace("n = 6;", "n = 60;");
    show(&diff, vec![sides("twins.rs", "", &(twins(0, 0) + &edited))], cx);
    assert_eq!(
        sent(&diff, cx),
        "twins.rs, after line 17 (the quoted lines have since changed or gone)\n+    let n = 4;\none\n\n\
         twins.rs:27 (some of the quoted lines have since changed or gone)\n+    let n = 6;\n+    return retry(n);\ntwo"
    );
    show(&diff, vec![sides("twins.rs", "", &twins(1, 8))], cx);
    assert!(sent(&diff, cx).starts_with("twins.rs:14\n"));
}

/// The text of the row the find is on.
fn found(diff: &Entity<DiffView>, cx: &mut VisualTestContext) -> Option<String> {
    diff.read_with(cx, |diff, _| Some(diff.row_of(diff.find.as_ref()?.active()?.unit)?.text()))
}

/// The file changes with find open: it counts again, stays on the match it
/// was on, and from one that went goes on to the next.
#[gpui::test]
fn find_follows_the_lines_as_they_change(cx: &mut TestAppContext) {
    let (diff, cx) = open(vec![sides("a.rs", "", "one\nneedle a\ntwo\nneedle b\n")], cx);
    diff.update_in(cx, |diff, window, cx| diff.open_find(window, cx));
    cx.simulate_input("needle");
    cx.run_until_parked();
    let count = |cx: &mut VisualTestContext| diff.read_with(cx, |diff, _| diff.find_count().unwrap().to_string());
    assert_eq!((count(cx), found(&diff, cx)), ("1 of 2".into(), Some("needle a".into())));
    show(&diff, vec![sides("a.rs", "", "needle new\nzero\none\nneedle a\ntwo\nneedle b\n")], cx);
    assert_eq!((count(cx), found(&diff, cx)), ("2 of 3".into(), Some("needle a".into())), "still on its match");
    diff.update(cx, |diff, cx| diff.step_find(true, cx));
    assert_eq!((count(cx), found(&diff, cx)), ("3 of 3".into(), Some("needle b".into())));
    diff.update(cx, |diff, cx| diff.step_find(false, cx));
    show(&diff, vec![sides("a.rs", "", "needle new\nzero\none\ntwo\nneedle b\n")], cx);
    assert_eq!((count(cx), found(&diff, cx)), ("2 of 2".into(), Some("needle b".into())), "its match gone, the next");
    press("diff-file-0", cx);
    assert_eq!((count(cx), found(&diff, cx)), ("no matches".into(), None), "nothing shown of a folded file");
    show(&diff, vec![sides("a.rs", "", "one\n")], cx);
    assert_eq!(count(cx), "no matches");
}

/// A file whose lines were not counted, or that has none, says no count.
#[gpui::test]
fn a_files_row_says_no_empty_count(cx: &mut TestAppContext) {
    let (mut empty, mut binary) = (sides("empty.txt", "", ""), sides("logo.png", "", ""));
    for file in [&mut empty, &mut binary] {
        (file.file.additions, file.file.deletions) = (0, 0);
    }
    binary.sides = Err(ferrite_reviewr::diff::Notice::Binary);
    let (_, cx) = open(vec![empty, binary, sides("a.rs", "a\n", "b\n")], cx);
    let mut says = |row: &'static str| {
        let text = cx.update(|window, _| window.debug_text(row)).expect("its row");
        text.iter().map(ToString::to_string).collect::<String>()
    };
    assert!(!says("diff-file-0").contains('+') && !says("diff-file-1").contains('+'));
    assert!(says("diff-file-2").contains("+1"));
}

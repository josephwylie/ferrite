use super::*;
use ferrite_core::protocol::WireReviewState;
use ferrite_reviewr::model::ChangeKind;
use gpui::TestAppContext;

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

fn files() -> Vec<FileSides> {
    vec![sides("src/a.rs", "let a = 1;\na\n", "let a = 2;\na\n")]
}

/// A Review in a window of its own, under its head, showing `files` and
/// holding the keyboard, the production keys bound.
fn open(
    files: Vec<FileSides>,
    cx: &mut TestAppContext,
) -> (Entity<ReviewView>, gpui::VisualTestContext) {
    cx.update(|cx| {
        ferrite_pane::pane::init_components(cx);
        bind_production_keys(cx);
    });
    let window = cx.add_window(|_, cx| {
        let composer = cx.new(Composer::new);
        let review = cx.new(|cx| {
            ReviewView::new(
                composer,
                Scope::Uncommitted,
                ferrite_core::settings::ReadingSize::STANDARD,
                cx,
            )
        });
        Host(review)
    });
    let mut cx = gpui::VisualTestContext::from_window(*window, cx);
    let review = window.update(&mut cx, |host, _, _| host.0.clone()).unwrap();
    review.update_in(&mut cx, |review, window, cx| {
        review.show(Scope::Uncommitted, files, cx);
        window.focus(&review.focus, cx);
    });
    cx.run_until_parked();
    (review, cx)
}

/// The production key table, built as the app builds it. The actions
/// only the cockpit declares are not in this program, and nothing in a
/// Review's window handles them, so their keys are left out.
fn bind_production_keys(cx: &mut gpui::App) {
    let table = ferrite_ui::keymap::bindings(ferrite_ui::keymap::Platform::Mac);
    let bindings: Vec<_> = table
        .into_iter()
        .filter_map(|(keystroke, action, context)| {
            let action = cx.build_action(action, None).ok()?;
            let context = context.map(|context| {
                gpui::KeyBindingContextPredicate::parse(context)
                    .expect("the keymap contexts parse")
                    .into()
            });
            let binding = gpui::KeyBinding::load(
                &keystroke,
                action,
                context,
                false,
                None,
                &gpui::DummyKeyboardMapper,
            );
            Some(binding.expect("the keymap keystrokes parse"))
        })
        .collect();
    cx.bind_keys(bindings);
}

/// The diff opens with its first file open and nothing picked; the first
/// ↓ picks the first line, ⇧↓ stretches the pick, `c` opens the field, ⏎
/// there (or its add) puts the comment on the Composer's shelf, the next
/// send carries it after the prompt's own words as herdr-reviewr formats
/// it, and ⌫ takes comments back one at a time.
#[gpui::test]
fn a_comment_from_the_keys_rides_the_next_prompt(cx: &mut TestAppContext) {
    let (review, mut cx) = open(files(), cx);
    let cx = &mut cx;
    review.read_with(cx, |review, _| {
        assert_eq!(review.selection, None, "nothing picked until asked");
        assert_eq!(review.lines[0], Line::File(0), "the file's row first");
        assert_eq!(review.lines.len(), 4, "the first file open");
    });
    cx.simulate_keystrokes("down down shift-down c");
    cx.simulate_input("why two?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    review.read_with(cx, |review, cx| {
        assert!(review.editor.is_none(), "the field closes on ⏎");
        let composer = review.composer.read(cx);
        assert_eq!(composer.attachment_count(), 1);
        let comment = composer.review_comments().get(0).expect("one comment");
        assert_eq!(comment.location(), "src/a.rs:1-2");
        assert_eq!(comment.lines, "+let a = 2;\n a");
        assert_eq!(comment.text, "why two?");
        assert_eq!(composer.prompt(), "src/a.rs:1-2\n+let a = 2;\n a\nwhy two?");
    });
    assert!(
        cx.debug_bounds("review-comment").is_some(),
        "the comment hangs under its lines"
    );
    // A twin by the mouse: the card's add saves it too, and ⌫ takes back
    // only the latest under the pick.
    cx.simulate_keystrokes("c");
    cx.simulate_input("why two?");
    let add = cx
        .debug_bounds("review-comment-save")
        .expect("the card's add");
    cx.simulate_click(add.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    let count = |cx: &mut gpui::VisualTestContext| {
        review.read_with(cx, |review, cx| {
            review.composer.read(cx).review_comments().len()
        })
    };
    assert_eq!(count(cx), 2);
    cx.simulate_keystrokes("backspace");
    assert_eq!(count(cx), 1);
    let remove = cx
        .debug_bounds("review-uncomment")
        .expect("the card's close");
    cx.simulate_click(remove.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(count(cx), 0);
    cx.simulate_keystrokes("tab");
    review.read_with(cx, |review, _| {
        assert_eq!(review.scope(), Scope::Branch, "⇥ steps the scope");
        assert!(review.diff.is_none(), "until the cockpit reads it");
    });
}

/// A file's row opens and folds it; a press dragged over the rows
/// stretches the pick, held inside the file it began in; a press alone
/// picks one row again.
#[gpui::test]
fn a_drag_stretches_the_pick_within_its_file(cx: &mut TestAppContext) {
    let mut two = files();
    two.push(sides("src/b.rs", "let b = 1;\nb\n", "let b = 2;\nb\n"));
    let (review, mut cx) = open(two, cx);
    let cx = &mut cx;
    let line =
        |cx: &mut gpui::VisualTestContext, selector| cx.debug_bounds(selector).expect("drawn");
    let none = gpui::Modifiers::none();
    let lines = |cx: &mut gpui::VisualTestContext| review.read_with(cx, |r, _| r.lines.len());
    assert_eq!(lines(cx), 5, "the second file folded");
    let second = line(cx, "review-line-4").center();
    cx.simulate_click(second, none);
    assert_eq!(lines(cx), 8, "a press opens it");
    let (from, over) = (
        line(cx, "review-line-1").center(),
        line(cx, "review-line-2").center(),
    );
    let past = line(cx, "review-line-5").center();
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    cx.simulate_mouse_move(over, MouseButton::Left, none);
    let picked = |cx: &mut gpui::VisualTestContext| review.read_with(cx, |r, _| r.selection);
    assert_eq!(picked(cx), Some(Selection { anchor: 1, head: 2 }));
    cx.simulate_mouse_move(past, MouseButton::Left, none);
    cx.simulate_mouse_up(past, MouseButton::Left, none);
    cx.run_until_parked();
    assert_eq!(
        picked(cx),
        Some(Selection { anchor: 1, head: 3 }),
        "held at the file's last row"
    );
    let comment = cx.debug_bounds("review-add-comment").expect("shown");
    assert!(line(cx, "review-line-3").contains(&comment.center()));
    cx.simulate_click(over, none);
    assert_eq!(picked(cx), Some(Selection::at(2)), "a press picks one row");
}

/// A long unchanged run folds; ⏎ on the fold opens it in place.
#[gpui::test]
fn a_fold_opens_in_place(cx: &mut TestAppContext) {
    let old: String = (1..=20).map(|n| format!("line {n}\n")).collect();
    let new = old.replace("line 20\n", "line twenty\n");
    let (review, mut cx) = open(vec![sides("notes.txt", &old, &new)], cx);
    let cx = &mut cx;
    let rows = |cx: &mut gpui::VisualTestContext| review.read_with(cx, |r, _| r.lines.len());
    let folded = rows(cx);
    assert!(folded < 22, "the unchanged head folds: {folded} lines");
    cx.simulate_keystrokes("down");
    assert_eq!(
        review.read_with(cx, |r, _| r.selection),
        Some(Selection::at(2)),
        "the first ↓ picks the first line, past the fold"
    );
    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
    assert_eq!(
        rows(cx),
        22,
        "the file's row and every line, the change two"
    );
}

/// `/` opens the search; its results open a file whole, whose lines
/// take a file comment; esc goes back to the diff.
#[gpui::test]
fn a_found_file_opens_whole_and_takes_comments(cx: &mut TestAppContext) {
    let (review, mut cx) = open(files(), cx);
    let cx = &mut cx;
    cx.simulate_keystrokes("/");
    cx.run_until_parked();
    assert!(cx.debug_bounds("review-search").is_some());
    review.update(cx, |review, cx| {
        let results = SearchResults {
            files: vec![ferrite_reviewr::search::FileHit {
                path: "README.md".into(),
                spans: Vec::new(),
            }],
            ..SearchResults::default()
        };
        review.show_found("", Ok(results), cx);
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        review.read_with(cx, |r, _| r.file_open().map(str::to_string)),
        Some("README.md".into())
    );
    review.update(cx, |review, cx| {
        review.show_file("README.md", "# Ferrite\nreviews\n".into(), cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down down c");
    cx.simulate_input("say more");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    review.read_with(cx, |review, cx| {
        let comment = review.composer.read(cx).review_comments().get(0).cloned();
        let comment = comment.expect("a file comment");
        assert_eq!(comment.location(), "README.md:2");
        assert!(!comment.diff_anchored);
    });
    cx.simulate_keystrokes("m");
    cx.run_until_parked();
    assert!(cx.debug_bounds("review-markdown-0").is_some(), "rendered");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(review.read_with(cx, |r, _| r.file_open().is_none()), "back");
}

/// `p` shows the pull request; a note stands in when there is none.
#[gpui::test]
fn the_pull_request_shows_in_the_slot(cx: &mut TestAppContext) {
    let (review, mut cx) = open(files(), cx);
    let cx = &mut cx;
    cx.simulate_keystrokes("p");
    cx.run_until_parked();
    assert!(review.read_with(cx, |r, _| r.pr_open()));
    review.update(cx, |review, cx| {
        review.show_pr(
            ReviewPullRequest {
                noun: "PR".into(),
                pr: Err("No PR yet. Ready to ship?".into()),
                unread: None,
            },
            cx,
        )
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("review-pr-note").is_some());
    cx.simulate_keystrokes("escape");
    assert!(
        !review.read_with(cx, |r, _| r.pr_open()),
        "back to the diff"
    );
}

/// A review that ended in a verdict with no words draws the verdict in
/// its card's header, not a blank card.
#[gpui::test]
fn an_empty_approval_shows_its_verdict_in_the_slot(cx: &mut TestAppContext) {
    let (review, mut cx) = open(files(), cx);
    let cx = &mut cx;
    cx.simulate_keystrokes("p");
    let approval = WirePrComment {
        id: None,
        author_is_bot: false,
        place: None,
        kind: WirePrCommentKind::Review,
        author: "cy".into(),
        anchor: "review".into(),
        verdict: Some(WireReviewState::Approved),
        body: String::new(),
        snippet: None,
        created_at: String::new(),
        resolved: false,
        outdated: false,
        thread: None,
        replies: Vec::new(),
    };
    let said = WirePrComment {
        verdict: None,
        body: "Looks good.".into(),
        ..approval.clone()
    };
    review.update(cx, |review, cx| {
        review.show_pr(
            ReviewPullRequest {
                noun: "PR".into(),
                pr: Ok(WirePr {
                    number: 3,
                    title: "Ship it".into(),
                    url: String::new(),
                    body: String::new(),
                    author: None,
                    author_avatar_url: None,
                    updated_at: None,
                    changed_files: None,
                    additions: None,
                    deletions: None,
                    state: WirePrState::Open,
                    draft: false,
                    head_oid: None,
                    viewer_is_author: false,
                    head: "f".into(),
                    base: "main".into(),
                    merge: WireMerge::Clean,
                    merging: Default::default(),
                    sync: WireSync::InSync,
                    checks: Vec::new(),
                    comments: vec![approval.clone(), said.clone()],
                    truncated: false,
                    checks_truncated: false,
                    comments_truncated: false,
                }),
                unread: None,
            },
            cx,
        )
    });
    cx.run_until_parked();
    let mut height = |id| cx.debug_bounds(id).expect("its card").size.height;
    let verdict_only = height("review-pr-comment-0");
    let with_words = height("review-pr-comment-1");
    assert!(
        verdict_only < with_words,
        "a verdict-only card has no blank body line"
    );
    assert_eq!(
        pr_comment_head(&approval),
        "cy \u{b7} review \u{b7} approved"
    );
}

/// ⌘F finds in the rows and steps between occurrences.
#[gpui::test]
fn find_steps_through_the_rows(cx: &mut TestAppContext) {
    let (review, mut cx) = open(files(), cx);
    let cx = &mut cx;
    cx.simulate_keystrokes("cmd-f");
    cx.simulate_input("let");
    cx.run_until_parked();
    let count = |cx: &mut gpui::VisualTestContext| {
        review.read_with(cx, |r, _| r.find.as_ref().and_then(|find| find.count()))
    };
    assert_eq!(count(cx), Some("1 of 2".into()));
    cx.simulate_keystrokes("enter");
    assert_eq!(count(cx), Some("2 of 2".into()));
    cx.simulate_keystrokes("escape");
    assert!(review.read_with(cx, |r, _| r.find.is_none()));
}

/// In the commits scope ⇧↓ stretches the pick to a run of commits and
/// ⏎ reviews the run's changes together, oldest to newest; a plain
/// click after it picks one commit again.
#[gpui::test]
fn a_run_of_commits_is_reviewed_together(cx: &mut TestAppContext) {
    let (review, mut cx) = open(files(), cx);
    let cx = &mut cx;
    let row = |sha: &str, subject: &str| CommitRow {
        sha: sha.repeat(40),
        subject: subject.into(),
        time: 0,
        author: String::new(),
        refs: Vec::new(),
        merge: false,
    };
    review.update(cx, |review, cx| {
        review.pick_scope(Scope::Commits, cx);
        review.show_commits(
            vec![row("c", "third"), row("b", "second"), row("a", "first")],
            cx,
        );
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down shift-down enter");
    cx.run_until_parked();
    review.read_with(cx, |review, _| {
        let pick = review.commit().expect("a run is under review");
        assert_eq!(
            pick,
            &CommitPick {
                oldest: "a".repeat(40),
                newest: "b".repeat(40),
            }
        );
        assert_eq!(
            review.commit_label(pick),
            "aaaaaaa..bbbbbbb \u{b7} 2 commits"
        );
    });
    review.update(cx, |review, cx| {
        review.move_commit_pick(0, false);
        review.open_commits(cx);
        let pick = review.commit().expect("one commit is under review");
        assert_eq!(pick, &CommitPick::single(&"c".repeat(40)));
        assert_eq!(review.commit_label(pick), "ccccccc third");
    });
}

/// `a` lists every file as reviewr's tree, directories collapsed and
/// the scope's changed file marked inside them; ⏎ opens a directory,
/// then a file whole; esc goes back to the diff.
#[gpui::test]
fn every_file_lists_as_a_tree_and_opens_whole(cx: &mut TestAppContext) {
    let (review, mut cx) = open(files(), cx);
    let cx = &mut cx;
    cx.simulate_keystrokes("a");
    cx.run_until_parked();
    assert!(review.read_with(cx, |r, _| r.tree_open()));
    review.update(cx, |review, cx| {
        let entry = |path: &str, ignored, is_dir| WorktreeEntry {
            path: path.into(),
            ignored,
            is_dir,
        };
        let listed = vec![
            entry("README.md", false, false),
            entry("src/a.rs", false, false),
            entry("src/b.rs", false, false),
            entry("target", true, true),
        ];
        review.show_tree(Ok(listed), cx);
    });
    cx.run_until_parked();
    let names = |cx: &mut gpui::VisualTestContext| {
        review.read_with(cx, |review, _| {
            let tree = review.tree.as_ref().unwrap();
            tree.rows()
                .into_iter()
                .map(|row| row.name)
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(names(cx), ["src", "target", "README.md"]);
    review.read_with(cx, |review, _| {
        let rows = review.tree.as_ref().unwrap().rows();
        assert!(
            matches!(
                rows[0].kind,
                RowKind::Dir {
                    has_change: true,
                    ..
                }
            ),
            "src holds the scope's change"
        );
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(names(cx), ["src", "a.rs", "b.rs", "target", "README.md"]);
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(
        review.read_with(cx, |r, _| r.file_open().map(str::to_string)),
        Some("src/b.rs".into())
    );
    assert!(!review.read_with(cx, |r, _| r.tree_open()));
    cx.simulate_keystrokes("a escape");
    cx.run_until_parked();
    assert!(!review.read_with(cx, |r, _| r.tree_open()), "back");
}

/// ⇧B opens the base picker on the base now; typing filters the
/// branches, ⏎ picks one, and a word no branch matches is picked as a
/// revision.
#[gpui::test]
fn the_base_picker_picks_a_branch_or_a_typed_revision(cx: &mut TestAppContext) {
    let (review, mut cx) = open(files(), cx);
    let cx = &mut cx;
    let picked = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let seen = picked.clone();
    cx.update(|_, cx| {
        cx.subscribe(&review, move |_, BasePicked(base), _| {
            seen.borrow_mut().push(base.clone())
        })
        .detach();
    });
    let row = |name: &str, is_default| reviewr::BaseRow {
        name: name.into(),
        is_default,
        current: false,
        tip_secs: 0,
        oid: None,
    };
    let bases = || Bases {
        rows: vec![
            row("main", true),
            row("develop", false),
            row("feature/x", false),
        ],
        picked: Some("develop".into()),
    };
    cx.simulate_keystrokes("shift-b");
    cx.run_until_parked();
    assert!(review.read_with(cx, |r, _| r.bases_open()));
    review.update(cx, |review, cx| review.show_bases(Ok(bases()), cx));
    cx.run_until_parked();
    assert_eq!(
        review.read_with(cx, |r, _| r.bases.as_ref().unwrap().pick),
        1
    );
    cx.simulate_input("feat");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!review.read_with(cx, |r, _| r.bases_open()));
    cx.simulate_keystrokes("shift-b");
    cx.run_until_parked();
    review.update(cx, |review, cx| review.show_bases(Ok(bases()), cx));
    cx.simulate_input("v1.2.0");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(*picked.borrow(), ["feature/x", "v1.2.0"]);
}

/// The gutter holds four digits, as the prototype's `  42 -`; a file
/// past them widens it for every file shown, so the numbers line up; a
/// fold counts the lines it hides.
#[gpui::test]
fn long_files_widen_the_gutter(cx: &mut TestAppContext) {
    let (review, mut cx) = open(files(), cx);
    let cx = &mut cx;
    let digits = |cx: &mut gpui::VisualTestContext| review.read_with(cx, |r, _| r.gutter);
    assert_eq!(digits(cx), GUTTER_DIGITS);
    let old: String = (1..=10_004).map(|n| format!("line {n}\n")).collect();
    let new = old.replace("line 1\n", "line one\n");
    review.update(cx, |review, cx| {
        let mut two = files();
        two.push(sides("notes.txt", &old, &new));
        review.show(Scope::Uncommitted, two, cx)
    });
    assert_eq!(digits(cx), 5, "five digits, the folded tail counted");
}

/// In a narrow slot the scopes give way, and the diff's `+N −N` and the
/// close stay whole inside the head.
#[gpui::test]
fn a_narrow_head_keeps_the_stat_in_view(cx: &mut TestAppContext) {
    let (_review, mut cx) = open(files(), cx);
    let cx = &mut cx;
    cx.simulate_resize(gpui::size(px(360.), px(600.)));
    cx.run_until_parked();
    let head = cx.debug_bounds("review-head").expect("the head");
    for part in ["review-stat", "review-close"] {
        let bounds = cx.debug_bounds(part).expect("drawn");
        assert!(
            bounds.right() <= head.right(),
            "{part} ends at {:?}, past the head's {:?}",
            bounds.right(),
            head.right()
        );
    }
}

/// A line's indent becomes padding, and its highlights follow its
/// code; a run over the indent alone goes.
#[test]
fn a_line_hangs_at_its_indent() {
    let style = HighlightStyle::default();
    let (cells, code, runs) = hang(
        "\t  let x = 1;",
        vec![(0..2, style), (3..6, style), (1..9, style)],
    );
    assert_eq!(cells, 6);
    assert_eq!(code, "let x = 1;");
    let ranges: Vec<_> = runs.into_iter().map(|(range, _)| range).collect();
    assert_eq!(ranges, vec![0..3, 0..6]);
}

/// Notes speak in sentences: reviewr's lower-case notices take a
/// capital, and its states that are no fault read plainly.
#[gpui::test]
fn notes_read_in_sentence_case(cx: &mut TestAppContext) {
    assert_eq!(
        sentence("binary file \u{b7} no line comments"),
        "Binary file \u{b7} no line comments"
    );
    assert_eq!(sentence(""), "");
    let (review, mut cx) = open(files(), cx);
    let cx = &mut cx;
    review.read_with(cx, |review, _| {
        assert_eq!(review.empty_note(), "No uncommitted changes");
        assert_eq!(
            review.error_note("not a git repository"),
            "No git repository here, so nothing to review"
        );
        assert_eq!(
            review.error_note("index.lock exists"),
            "Can\u{2019}t read the uncommitted changes \u{b7} index.lock exists"
        );
    });
}

/// The slot as the cockpit draws it: the head over the Review.
struct Host(Entity<ReviewView>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let head = self.0.update(cx, |review, cx| review.head(cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(head)
            .child(self.0.clone())
    }
}

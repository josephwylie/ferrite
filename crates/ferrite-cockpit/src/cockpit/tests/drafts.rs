//! A Thread's unsent line outlives its Pane and the window.
use super::operator::Operator;
use super::sends::{held, left, staged, whole_draft, Refusal, WORDS};
#[allow(unused_imports)]
use super::*;
use ferrite_core::draft_content::DraftContent;
use ferrite_core::drafts::Drafts;

/// `thread` as the drafts file names this computer's.
pub(super) fn saved_here(thread: ThreadKey) -> ferrite_core::SavedThread {
    ferrite_core::SavedThread {
        machine: ferrite_core::MachineKey(None),
        thread: thread.thread(),
    }
}

fn words(text: &str) -> DraftContent {
    DraftContent {
        text: text.into(),
        ..DraftContent::default()
    }
}

/// The draft the window has written for `thread`.
fn on_disk(op: &Operator, thread: ThreadKey) -> Option<DraftContent> {
    Drafts::load(op.saved()).thread(&saved_here(thread)).cloned()
}

/// What is typed is written once the typing pauses, and again when the
/// window quits, for the next launch to find.
#[gpui::test]
fn the_line_typed_is_written_for_the_next_launch(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("drafts-written", 1);
    let thread = core.threads()[0];
    let mut op = Operator::open(cx, core, &fake);
    op.type_text("half a thought");
    assert_eq!(on_disk(&op, thread), None, "not on every key");
    op.pause();
    assert_eq!(on_disk(&op, thread), Some(words("half a thought")));

    // Sending empties the line, and the draft goes with it.
    op.press("enter");
    op.pause();
    assert_eq!(on_disk(&op, thread), None);
}

/// A Thread's Pane opens with the line it was left with.
#[gpui::test]
fn a_pane_opens_with_the_line_it_was_left_with(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("drafts-restored", 1);
    let saved = scratch("drafts-restored-prefs");
    left(&saved, core.threads()[0], words("where I left off"));
    let mut op = Operator::open_saved(cx, core, &fake, &saved);
    assert_eq!(op.draft(), "where I left off");
}

/// A whole draft (a literal "> " line, a quote, a file, a review comment
/// and an annotation) is on disk after the window quits, and the next
/// launch's Composer shows every part as a control, the "> " line still
/// words.
#[gpui::test]
fn a_whole_draft_comes_back_after_a_restart(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("drafts-restart", 1);
    let thread = core.threads()[0];
    let saved = scratch("drafts-restart-prefs");
    left(&saved, thread, whole_draft("drafts-restart"));
    let mut op = Operator::open_saved(cx, core, &fake, &saved);
    op.type_text("\n> not a quote");
    let before = held(&mut op);
    assert_eq!(before.0, format!("{WORDS}\n> not a quote"));

    let (core, fake) = cockpit("drafts-restart-again", 1);
    // The relaunch holds its machine under a new id.
    let thread = core.key(thread.thread());
    assert_eq!(core.threads()[0], thread);
    op.restart(core, &fake);
    assert_eq!(held(&mut op), before, "the same words and attachments");
    for control in [
        "cite-chip-0",
        "review-attachment",
        "browser-annotation-attachment",
    ] {
        assert!(op.shows(control), "{control} is drawn");
    }
}

/// A new Pane written in and then closed is discarded: the next launch
/// neither reopens it nor finds it in the file. ⌘W is the operator's way of
/// closing it.
#[gpui::test]
fn cmd_w_discards_a_new_pane_for_good(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("drafts-cmd-w", 1);
    let thread = core.threads()[0];
    let mut op = Operator::open(cx, core, &fake);
    op.press("cmd-n");
    op.type_text("never send this");
    op.pause();
    assert!(
        std::fs::read_to_string(op.saved().join(Drafts::FILE))
            .unwrap()
            .contains("never send this"),
        "the pane's words are on disk while it is open"
    );

    op.press("cmd-w");
    op.pause();
    assert!(
        !std::fs::read_to_string(op.saved().join(Drafts::FILE))
            .unwrap()
            .contains("never send this"),
        "the file forgot the discarded pane"
    );
    let (core, fake) = cockpit("drafts-cmd-w-again", 1);
    // The relaunch holds its machine under a new id.
    let thread = core.key(thread.thread());
    assert_eq!(core.threads()[0], thread);
    op.restart(core, &fake);
    assert!(
        op.shows(&format!("view-thread-{}", thread.thread().get())),
        "no new Pane comes back: the Thread is shown"
    );
    assert_ne!(op.draft(), "never send this");
}

/// A prompt taken back from the queue (Enter on the empty line) returns as the parts it was sent
/// with: its quote is a control again and a literal "> " line stays words.
#[gpui::test]
fn a_queued_prompt_taken_back_returns_whole(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("drafts-queued", 1);
    let saved = scratch("drafts-queued-prefs");
    let quoted = DraftContent {
        replies: vec![ferrite_core::replies::Reply::new("a passage", "why")],
        ..DraftContent::default()
    };
    left(&saved, core.threads()[0], quoted);
    let mut op = Operator::open_saved(cx, core, &fake, &saved);
    op.hear(SessionEvent::TextDelta {
        text: "working".into(),
    });
    op.type_text("\n> literal");
    op.press("enter");
    op.press("enter");
    assert_eq!(op.count("cite-chip-"), 1, "the quote is a control again");
    assert_eq!(op.text("cite-chip-0"), ["why"], "the quote's comment");
    assert_eq!(op.draft(), "\n> literal", "the \"> \" line stays words");
    // Sent again once the turn is over, the quote goes as the quote it was.
    op.hear(SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    });
    op.press("enter");
    let sent = op.sent().last().cloned().unwrap_or_default();
    assert!(sent.contains("a passage") && sent.contains("why"), "{sent:?}");
}

/// A send that fails gives back a literal "> " line as words, not as a
/// quote, beside the attachments it was sent with.
#[gpui::test]
fn a_failed_send_returns_a_literal_quote_marker_as_words(cx: &mut TestAppContext) {
    let (mut op, _fake) = staged("drafts-refused", Some(Refusal::Delivery), cx);
    op.type_text("\n> literal");
    op.press("enter");
    let (text, files, replies, review, annotations) = held(&mut op);
    assert!(text.ends_with("\n> literal"), "{text:?}");
    assert_eq!((files, replies, review, annotations), (1, 1, 1, 1));
}

/// The tests below reach inside the window: what they claim is not the
/// operator's to see or do (see each).
mod inside {
    use super::*;

    /// A scratch directory for the window's preferences, so no test writes
    /// where the operator's own files are.
    fn prefs_in(name: &str) -> Preferences {
        let dir = scratch(name);
        std::fs::create_dir_all(&dir).unwrap();
        Preferences {
            dir,
            ..Preferences::ephemeral()
        }
    }


    fn prefs_at(dir: &std::path::Path) -> Preferences {
        Preferences {
            dir: dir.to_path_buf(),
            ..Preferences::ephemeral()
        }
    }


    fn window_with(
        core: Cockpit,
        prefs: Preferences,
        cx: &mut TestAppContext,
    ) -> (Entity<CockpitView>, &mut gpui::VisualTestContext) {
        bind_production_keys(cx);
        let (view, cx) = add_cockpit_window(cx, |_, cx| {
            CockpitView::new_with_settings(core, Provider::Claude, prefs, cx)
        });
        cx.simulate_resize(gpui::size(px(1000.), px(700.)));
        tick(cx);
        (view, cx)
    }


    /// A new Pane's draft is written with the provider and effort it was aimed
    /// at, and comes back as a new Pane with both. Left inside: the claim is
    /// the saved binding whole, of which the window draws a part.
    #[gpui::test]
    fn a_new_pane_comes_back_with_its_words_and_binding(cx: &mut TestAppContext) {
        let (core, _fake) = cockpit("drafts-fresh", 0);
        let prefs = prefs_in("drafts-fresh-prefs");
        let dir = prefs.dir.clone();
        let (view, cx) = window_with(core, prefs, cx);
        cx.simulate_input("> first thoughts");
        tick(cx);
        let binding = view.update(cx, |view, cx| {
            let focused = view.focused(cx);
            view.panes[focused]
                .update_draft(cx, |draft| draft.binding.choose_effort(Some("high".into())))
                .unwrap();
            view.save_drafts(cx);
            view.panes[focused].read(cx).draft().unwrap().binding.clone()
        });
        drop(view);

        let (core, _fake) = cockpit("drafts-fresh-again", 0);
        let (view, cx) = window_with(core, prefs_at(&dir), cx);
        view.read_with(cx, |view, cx| {
            let pane = &view.panes[view.focused(cx)];
            assert_eq!(pane.read(cx).composer.read(cx).text(), "> first thoughts");
            // Each run keys this computer anew: the binding is the one saved,
            // its Project this run's.
            let here = ferrite_core::MachineKey(None);
            let restored = pane.read(cx).draft().map(|draft| &draft.binding).unwrap();
            assert_eq!(restored.saved(here.clone()), binding.saved(here));
            assert_eq!(Some(restored.project().machine()), view.cockpit.read(cx).this_computer());
        });
    }

    /// A new Pane brought back on its Project's current checkout opens its
    /// Workspace menu naming the branch: the launch asks git about it, though
    /// nothing else tells the window before the pump's first beat. Left
    /// inside: aiming a new Pane at a folder goes through the system's folder
    /// picker, which the test platform does not draw.
    #[gpui::test]
    fn a_new_pane_comes_back_with_its_checkout_named(cx: &mut TestAppContext) {
        let base = scratch("drafts-checkout");
        let repo = repo_in(&base);
        let switched = std::process::Command::new("git")
            .args(["switch", "-q", "-c", "feature/restored"])
            .current_dir(&repo)
            .output()
            .expect("git switch");
        assert!(switched.status.success(), "git switch: {switched:?}");
        let launch = || Cockpit::new(Store::open(base.join("threads")).unwrap(), Box::new(Fake::default()));
        let prefs = prefs_in("drafts-checkout-prefs");
        let dir = prefs.dir.clone();
        let (view, cx) = window_with(launch(), prefs, cx);
        view.update(cx, |view, cx| view.aim_launch(&repo, cx));
        cx.simulate_input("where it runs");
        view.update(cx, |view, cx| view.save_drafts(cx));
        drop(view);

        // The next launch, its queued work done and its pump's clock still.
        let (view, cx) = add_cockpit_window(cx, |_, cx| {
            CockpitView::new_with_settings(launch(), Provider::Claude, prefs_at(&dir), cx)
        });
        cx.run_until_parked();
        let first_row = view.update(cx, |view, cx| {
            let pane = &view.panes[view.focused(cx)];
            assert_eq!(pane.read(cx).composer.read(cx).text(), "where it runs", "the draft came back");
            view.open_band_menu(pane::BandChip::Workspace, false, cx);
            let open = view.band_menu().expect("the workspace menu is open");
            (open.rows[0].name.to_string(), open.rows[0].detail.to_string())
        });
        assert_eq!(
            first_row,
            ("Current checkout".to_string(), "feature/restored".to_string())
        );
    }
}

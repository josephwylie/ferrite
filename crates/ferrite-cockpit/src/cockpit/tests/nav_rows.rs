//! A nav row's line: its title against a long branch, and a failed
//! Thread's mark until the failure is seen.
#[allow(unused_imports)]
use super::*;

/// Discover `count` subagents under a Thread's Main.
fn subagents(fake: &Fake, stream: usize, count: usize) {
    for n in 0..count {
        let key = ferrite_core::activity::AgentKey::new(
            Provider::Claude,
            "title-first",
            &format!("child-{stream}-{n}"),
        );
        let mut info = ferrite_core::activity::AgentInfo::new(key);
        info.parent = Some(ferrite_core::activity::Subject::Main);
        fake.streams.borrow()[stream]
            .send(SessionEvent::Activity(
                ferrite_core::activity::ActivityEvent::Discovered(info),
            ))
            .unwrap();
    }
}

/// A row's title takes what its line leaves. At the nav's own width, a
/// Thread on a long worktree branch that runs five subagents is one `ROW`
/// line: its mark, the title from the mark's slot to the age, and no
/// branch — a long branch can never squeeze the title. The branch and the
/// subagent count are the hover card's, not the row's.
#[gpui::test]
fn a_row_title_takes_its_line_and_the_branch_stays_off_it(cx: &mut TestAppContext) {
    use ferrite_ui::theme::{AGE_W, ICON, ROW, S4};
    let (core, fake) = cockpit("nav-title-first", 2);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    subagents(&fake, 0, 5);
    subagents(&fake, 1, 5);
    tick(cx);
    let threads = view.read_with(cx, |view, _| {
        [
            view.panes[0].thread().unwrap(),
            view.panes[1].thread().unwrap(),
        ]
    });
    let long_branch = "worktree-pay-api-migration-cleanup-and-retry";
    view.update(cx, |view, cx| {
        for (thread, title) in threads.iter().zip([
            "Switch the payment worker to the new settlement queue",
            "Fix",
        ]) {
            view.cockpit.update(cx, |cockpit, _| cockpit.rename_thread(*thread, title).now().unwrap());
            view.facts.renamed(view.cockpit.read(cx), *thread);
        }
        view.facts.set_branches(
            threads
                .iter()
                .map(|thread| {
                    (
                        *thread,
                        Some(ferrite_core::checkout::BranchStatus {
                            branch: Some(long_branch.into()),
                            ..Default::default()
                        }),
                    )
                })
                .collect(),
        );
        cx.notify();
    });
    tick(cx);
    assert_eq!(
        view.read_with(cx, |view, _| view.nav_width()),
        ferrite_nav::WIDTH,
        "the nav at its default width"
    );
    for thread in &threads {
        let id = thread.thread().get();
        let title = bounds(cx, format!("nav-title-{id}"));
        let row = bounds(cx, format!("nav-thread-{id}"));
        let age = bounds(cx, format!("nav-row-time-{id}"));
        assert_eq!(row.size.height, px(ROW), "one line");
        let start = row.left() + px(S4 + ICON + S4);
        assert!(
            (title.left() - start).abs() < px(0.5),
            "the title starts past the mark's slot: {title:?} in {row:?}"
        );
        assert!(title.right() <= age.left() - px(S4) + px(0.5), "and ends before the age");
        assert_eq!(age.size.width, px(AGE_W));
        assert!(debug_bounds(cx, format!("nav-card-branch-{id}")).is_none(), "no branch line");
        for gone in ["nav-subagents", "nav-mark"] {
            assert!(
                debug_bounds(cx, format!("{gone}-{id}")).is_none(),
                "{gone} is the tooltip's, not the line's"
            );
        }
    }
}

/// Fix 2: a Thread whose turn ended in an error reads `failed` in the nav,
/// and its dot is `DANGER` there, in the rail and in the Pane head — never
/// the idle grey beside a red word. The failure is a finish: once seen it
/// says nothing and wears no dot, as a seen `done` does.
#[gpui::test]
fn a_failed_threads_dot_is_blocked_until_the_failure_is_seen(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("failed-dot", 1);
    let (view, cx) = add_unfocused_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1280.), px(800.)));
    for event in [
        SessionEvent::TextDelta {
            text: "Running the pump test.".into(),
        },
        SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Error("API Error: 529 overloaded".into()),
            cost_usd: None,
        },
    ] {
        fake.streams.borrow()[0].send(event).unwrap();
    }
    tick(cx);
    view.read_with(cx, |view, cx| {
        let thread = view.cockpit.read(cx).threads()[0];
        let row = view.thread_row(thread, cx);
        assert_eq!(row.status, nav::ThreadState::Failed, "unseen, it failed");
        assert_eq!(
            row.status.mark(),
            Some(ferrite_ui::status_mark::Mark::Dot(ferrite_ui::theme::DANGER)),
            "its row wears the red dot"
        );
        assert_eq!(row.status.word(), Some(ferrite_ui::theme::words::FAILED));
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let thread = view.cockpit.read(cx).threads()[0];
        assert!(!view.cockpit.read(cx).notifications(view.cockpit.read(cx).first_machine()).attention(thread.thread()), "seen");
        let row = view.thread_row(thread, cx);
        assert_eq!(row.status, nav::ThreadState::Rest, "seen, it is at rest");
        assert_eq!(row.status.mark(), None, "and wears no dot");
        assert_eq!(row.status.word(), None, "nor says a word");
    });
}

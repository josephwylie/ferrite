//! A PR action stays with its PR from the press to the forge's word on
//! it: pending while the agent has it, failed with a way to retry, done
//! once the PR shows it. The forge holds each read until the test
//! answers it.
use super::forge::{open_pr_tab, pr48, pr48_as, read, says};
use super::operator::{Operator, COMPOSER};
use super::*;
use ferrite_client::cockpit::HeldRead;
use ferrite_reviewr::forge::{Merge, PrSnapshot, PrState};

/// A Thread on PR #48, its tab open and read as `pr`, whose later forge
/// reads wait for the test.
fn on_pr(name: &str, pr: PrSnapshot, cx: &mut TestAppContext) -> (Operator, Fake) {
    let folder = plain_folder(name);
    let (mut core, fake) = cockpit_in(name, 1, &folder);
    core.fixture_forge(folder.clone(), says(pr.clone()));
    core.fixture_hold_pr_reads(folder);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    open_pr_tab(&mut op);
    waiting(&mut op).pop().unwrap().answer(read(pr));
    op.until(|op| op.shows("pr-title"));
    (op, fake)
}

/// The reads waiting at the forge, once there is one since the last look.
fn waiting(op: &mut Operator) -> Vec<HeldRead> {
    let mut reads = Vec::new();
    op.until(|op| {
        reads.extend(op.waiting_reads());
        !reads.is_empty()
    });
    reads
}

/// Merge, pressed twice: the first arms it.
fn merge(op: &mut Operator) {
    op.click("pr-primary");
    op.click("pr-primary");
}

/// The words of the action's notice strip, as drawn; `None` when none is.
fn said(op: &mut Operator) -> Option<String> {
    op.shows("pr-action").then(|| op.text("pr-action").join(" "))
}

/// The agent works on what it was handed, then its turn ends.
fn end_turn(op: &mut Operator) {
    op.hear(SessionEvent::TextDelta {
        text: "on it".into(),
    });
    op.hear(SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    });
}

/// The agent is mid-turn.
fn working(op: &mut Operator) {
    op.hear(SessionEvent::TextDelta {
        text: "working".into(),
    });
}

/// Asking about the PR puts it in the Thread's own Composer, after what
/// was typed there, and sends nothing.
#[gpui::test]
fn asking_about_a_pr_prepares_its_current_composer_without_sending(cx: &mut TestAppContext) {
    let (mut op, _fake) = on_pr("pr-ask-composer", pr48(), cx);
    op.click(COMPOSER);
    op.type_text("My draft");
    op.click("pr-more");
    op.choose("Ask a question");
    let draft = op.draft();
    assert!(draft.starts_with("My draft\n\n"), "{draft:?}");
    assert!(draft.contains("https://github.com/o/r/pull/48"), "{draft:?}");
    assert!(op.sent().is_empty());
}

/// Merge hands off once, shows it is running and cannot be pressed again,
/// and when the agent's turn ends the PR is read: merged, it is done.
#[gpui::test]
fn a_merge_is_pending_until_the_pr_shows_it_merged(cx: &mut TestAppContext) {
    let (mut op, _fake) = on_pr("pr-act-merge", pr48(), cx);
    merge(&mut op);
    assert_eq!(op.sent().len(), 1);
    assert!(op.sent()[0].contains("gh pr merge 48"));
    let words = said(&mut op).expect("the strip says so");
    assert!(words.contains("the agent is on it"), "{words}");

    merge(&mut op);
    assert_eq!(op.sent().len(), 1, "pressing again sends nothing more");

    end_turn(&mut op);
    assert!(said(&mut op).unwrap().contains("checking the PR"));
    waiting(&mut op)
        .pop()
        .expect("the PR is read after the turn")
        .answer(read(pr48_as(PrState::Merged)));
    op.until(|op| op.shows("pr-pill"));
    assert!(said(&mut op).unwrap().contains("Merged #48"));
    assert!(op.shows("pr-pill"), "the PR shows merged");
    op.click("pr-action-dismiss");
    assert!(!op.shows("pr-action"));
}

/// The agent finished and the PR still is not merged: the action failed,
/// the PR's content stays, and Retry hands it off again.
#[gpui::test]
fn a_merge_the_pr_does_not_show_fails_and_retries(cx: &mut TestAppContext) {
    let (mut op, _fake) = on_pr("pr-act-unmerged", pr48(), cx);
    merge(&mut op);
    end_turn(&mut op);
    waiting(&mut op).pop().unwrap().answer(read(pr48()));
    op.until(|op| said(op).is_some_and(|words| words.contains("failed")));
    assert!(op.shows("pr-title"), "the PR's content stays");
    assert!(op.shows("pr-action-retry"));

    op.click("pr-action-retry");
    assert_eq!(op.sent().len(), 2, "retry asks the agent again");
    assert!(said(&mut op).unwrap().contains("the agent is on it"));
}

/// A send the Session refuses clears at once into a failure; the words
/// typed in the Composer are still there, and Retry works once it can.
#[gpui::test]
fn a_refused_hand_off_fails_and_keeps_the_typed_words(cx: &mut TestAppContext) {
    let (mut op, fake) = on_pr("pr-act-refused", pr48(), cx);
    op.click(COMPOSER);
    op.type_text("half a thought");
    *fake.fail_send.borrow_mut() = true;
    merge(&mut op);
    assert!(op.sent().is_empty());
    let words = said(&mut op).unwrap();
    assert!(words.contains("failed"), "{words}");
    assert_eq!(op.draft(), "half a thought");

    *fake.fail_send.borrow_mut() = false;
    op.click("pr-action-retry");
    assert_eq!(op.sent().len(), 1);
    assert!(said(&mut op).unwrap().contains("the agent is on it"));
}

/// Behind a running turn the action is queued, and stays its PR's while
/// the Panel shows another tab.
#[gpui::test]
fn a_queued_action_stays_with_its_pr_through_another_tab(cx: &mut TestAppContext) {
    let (mut op, _fake) = on_pr("pr-act-queued", pr48(), cx);
    working(&mut op);
    merge(&mut op);
    let words = said(&mut op).unwrap();
    assert!(words.contains("queued behind"), "{words}");

    op.click("panel-tab-Overview");
    assert!(!op.shows("pr-action"));
    op.click("panel-tab-PullRequest-48");
    let words = said(&mut op).expect("shown on its return");
    assert!(words.contains("queued behind"), "kept off its tab: {words}");
}

/// A PR the forge reports as conflicting offers no Merge, and says why.
#[gpui::test]
fn a_conflicting_pr_cannot_be_merged(cx: &mut TestAppContext) {
    let pr = PrSnapshot {
        merge: Merge::Conflicting,
        ..pr48()
    };
    let (mut op, _fake) = on_pr("pr-act-conflict", pr, cx);
    assert!(op.shows("pr-action"), "the reason shows");
    merge(&mut op);
    assert!(op.sent().is_empty());
    op.click("pr-more");
    assert!(op.menu().contains(&"Merge now".to_string()), "Merge now is there");
    op.choose("Merge now");
    assert!(op.sent().is_empty(), "and off");
}

/// A queued action the user takes back never ran: an unrelated turn's end
/// resolves nothing, and the strip is gone.
#[gpui::test]
fn a_queued_action_taken_back_is_withdrawn(cx: &mut TestAppContext) {
    let (mut op, _fake) = on_pr("pr-act-withdrawn", pr48(), cx);
    working(&mut op);
    merge(&mut op);
    assert!(said(&mut op).unwrap().contains("queued behind"));

    op.click("queued-close-0");
    end_turn(&mut op);
    assert_eq!(said(&mut op), None, "withdrawn, not merged or failed");
    op.pause();
    assert!(op.waiting_reads().is_empty(), "no PR read was asked");
}

/// Retry is hit twice in a row: the second click lands where the first
/// did, and must not abandon the action the first handed off.
#[gpui::test]
fn a_second_click_on_retry_does_not_stop_waiting(cx: &mut TestAppContext) {
    let (mut op, fake) = on_pr("pr-act-retry-twice", pr48(), cx);
    *fake.fail_send.borrow_mut() = true;
    merge(&mut op);
    *fake.fail_send.borrow_mut() = false;
    let retry = op.middle("pr-action-retry");
    op.click_at(retry);
    assert!(said(&mut op).unwrap().contains("the agent is on it"));
    op.click_at(retry);
    let words = said(&mut op).unwrap();
    assert!(words.contains("the agent is on it"), "{words}");
    assert_eq!(op.sent().len(), 1);
}

/// The PR cannot be read after the agent finished: the outcome is not
/// judged, the strip says so, and Retry reads again.
#[gpui::test]
fn a_failed_read_back_offers_a_retry_of_the_read(cx: &mut TestAppContext) {
    let (mut op, _fake) = on_pr("pr-act-read-failed", pr48(), cx);
    merge(&mut op);
    end_turn(&mut op);
    waiting(&mut op).pop().unwrap().fail("offline");
    op.until(|op| said(op).is_some_and(|words| words.contains("could not be read")));
    op.click("pr-action-retry");
    assert_eq!(op.sent().len(), 1, "the read again, not the merge");
    waiting(&mut op)
        .pop()
        .expect("the PR is read again")
        .answer(read(pr48_as(PrState::Merged)));
    op.until(|op| said(op).is_some_and(|words| words.contains("Merged #48")));
}

mod inside {
    use super::*;

    /// A queued action is picked up in the frame the turn before it ends:
    /// that turn's end does not settle it; the turn that runs it does.
    /// Inside: the provider's word that it started the queued prompt
    /// names the prompt's client id, which only the Engine's queue holds.
    #[gpui::test]
    fn a_queued_action_a_turn_picks_up_runs_and_is_checked(cx: &mut TestAppContext) {
        let folder = plain_folder("pr-act-picked-up");
        let (mut core, fake) = cockpit_in("pr-act-picked-up", 1, &folder);
        core.fixture_forge(folder.clone(), says(pr48()));
        core.fixture_hold_pr_reads(folder);
        bind_production_keys(cx);
        let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
        cx.simulate_resize(gpui::size(px(1900.), px(900.)));
        tick(cx);
        let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
        let reads = |cx: &mut gpui::VisualTestContext| {
            view.update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.take_held_reads()))
        };
        until(cx, |cx| cx.debug_bounds("panel-pr").is_some());
        view.update(cx, |view, cx| view.open_pr_surface(thread, cx));
        let mut first = Vec::new();
        until(cx, |cx| {
            first.extend(reads(cx));
            !first.is_empty()
        });
        first.pop().unwrap().answer(read(pr48()));
        until(cx, |cx| cx.debug_bounds("pr-title").is_some());
        let said = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, _| window.debug_text("pr-action"))
                .map(|lines| lines.iter().map(ToString::to_string).collect::<Vec<_>>().join(" "))
        };
        let click = |id: &'static str, cx: &mut gpui::VisualTestContext| {
            let at = cx.debug_bounds(id).unwrap().center();
            cx.simulate_click(at, gpui::Modifiers::none());
            tick(cx);
        };

        fake.streams.borrow()[0]
            .send(SessionEvent::TextDelta {
                text: "working".into(),
            })
            .unwrap();
        tick(cx);
        click("pr-primary", cx);
        click("pr-primary", cx);
        let id = view.read_with(cx, |view, cx| {
            view.cockpit.read(cx).thread(thread).unwrap().queue()[0].id.clone()
        });
        let stream = fake.streams.borrow()[0].clone();
        stream
            .send(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Completed,
                cost_usd: None,
            })
            .unwrap();
        stream
            .send(SessionEvent::Queue(ferrite_core::QueueEvent::Started {
                historical: false,
                client_id: id,
                text: None,
            }))
            .unwrap();
        tick(cx);
        for held in reads(cx) {
            held.answer(read(pr48()));
        }
        tick(cx);
        let said_now = said(cx).unwrap();
        assert!(said_now.contains("the agent is on it"), "{said_now}");
        stream
            .send(SessionEvent::TextDelta {
                text: "on it".into(),
            })
            .unwrap();
        tick(cx);
        stream
            .send(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Completed,
                cost_usd: None,
            })
            .unwrap();
        tick(cx);
        let mut after = Vec::new();
        until(cx, |cx| {
            after.extend(reads(cx));
            !after.is_empty()
        });
        after
            .pop()
            .expect("the PR is read once the merge turn ends")
            .answer(read(pr48_as(PrState::Merged)));
        until(cx, |cx| said(cx).is_some_and(|words| words.contains("Merged #48")));
    }
}

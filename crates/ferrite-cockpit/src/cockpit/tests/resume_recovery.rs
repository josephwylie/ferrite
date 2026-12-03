//! A Thread whose provider lost its native conversation says so, keeps the
//! prompt, and starts a fresh native conversation only when asked: once, in
//! the same Thread. A conversation merely in use elsewhere is only refused.
use super::operator::Operator;
use super::*;

const OLD: &str = "old-native";
const PROMPT: &str = "carry on from where we stopped";

struct Meter;

impl ferrite_client::cockpit::RssSampler for Meter {
    fn sample(&mut self, _: ThreadId, _: Option<u32>) -> Option<u64> {
        Some(u64::MAX)
    }
}

/// A Thread that has spoken under native id `OLD`, then lost its Session and
/// whose provider refuses to resume `OLD` with `words`: the core, before
/// its window opens.
fn lost_core(name: &str, words: &str) -> (Cockpit, Fake, ThreadKey) {
    let (mut core, fake) = cockpit(name, 1);
    let thread = core.threads()[0];
    let _ = core.send(thread, "first question".into());
    let stream = fake.streams.borrow()[0].clone();
    stream
        .send(SessionEvent::Init {
            session_id: OLD.into(),
            model: String::new(),
        })
        .unwrap();
    stream
        .send(SessionEvent::TextDelta {
            text: "first answer\n\n".into(),
        })
        .unwrap();
    stream
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    // The turn is heard, as the window it opened under would have.
    let _ = core.pump();
    core.watch_memory(Box::new(Meter), 1);
    *fake.fail.borrow_mut() = true;
    assert_eq!(core.sweep().len(), 1, "the restart fails: no Session");
    *fake.fail.borrow_mut() = false;
    *fake.refused_resume.borrow_mut() = Some((OLD.into(), words.into()));
    (core, fake, thread)
}

/// `lost_core`'s window, wide enough that the nav stands open.
fn lost(name: &str, words: &str, cx: &mut TestAppContext) -> (Operator, Fake, ThreadKey) {
    let (core, fake, thread) = lost_core(name, words);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1600., 900.);
    (op, fake, thread)
}

/// Let the provider's starts, off the window's thread, land.
fn settle(op: &mut Operator) {
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(5));
        op.settle();
    }
}

#[gpui::test]
fn a_lost_conversation_is_recovered_from_the_offer_once_in_the_same_thread(
    cx: &mut TestAppContext,
) {
    let (mut op, fake, thread) = lost(
        "resume-gone",
        "no rollout found for thread id old-native",
        cx,
    );
    op.type_text(PROMPT);
    op.press("enter");
    settle(&mut op);

    assert_eq!(op.draft(), PROMPT, "the prompt is back");
    let offer = format!("resume-fresh-{}", thread.thread().get());
    let shown = format!("resume-offer-{}", thread.thread().get());
    assert!(op.shows(&shown), "the offer is shown");
    assert!(op.shows(&offer), "the control is shown");
    let attempts = fake.resumed.borrow().len();

    op.press("enter");
    settle(&mut op);
    assert_eq!(
        fake.resumed.borrow().len(),
        attempts,
        "sending again does not retry the lost conversation"
    );
    assert_eq!(op.draft(), PROMPT, "and keeps the prompt");

    op.click(&offer);
    settle(&mut op);

    assert_eq!(
        fake.resumed.borrow().last().unwrap(),
        &None,
        "a new native conversation"
    );
    let sent = op.sent();
    assert_eq!(
        sent.iter().filter(|text| text.contains(PROMPT)).count(),
        1,
        "the prompt went out once: {sent:?}"
    );
    assert!(
        sent.last().unwrap().contains("first question"),
        "with the earlier turns as context: {sent:?}"
    );
    assert_eq!(op.draft(), "");
    assert!(!op.shows(&shown), "the offer is gone");
    // Tall enough that the earlier turn is drawn above the new one.
    op.resize(1600., 2400.);
    let pane = format!("pane-root-{}", thread.thread().get());
    let said = op.text(&pane);
    assert!(
        said.iter().any(|text| text.contains("first question")),
        "the old transcript stays: {said:?}"
    );
    assert_eq!(op.count("nav-thread-"), 1, "the same Thread");
}

#[gpui::test]
fn a_fresh_start_that_fails_keeps_the_prompt_and_does_not_loop(cx: &mut TestAppContext) {
    let (mut op, fake, thread) = lost(
        "resume-fresh-fails",
        "no rollout found for thread id old-native",
        cx,
    );
    op.type_text(PROMPT);
    op.press("enter");
    settle(&mut op);
    let offer = format!("resume-fresh-{}", thread.thread().get());

    *fake.fail.borrow_mut() = true;
    op.click(&offer);
    settle(&mut op);

    assert_eq!(op.draft(), PROMPT, "the prompt is kept");
    assert!(op.sent().iter().all(|text| !text.contains(PROMPT)));
    let attempts = fake.resumed.borrow().len();
    settle(&mut op);
    assert_eq!(
        fake.resumed.borrow().len(),
        attempts,
        "nothing starts again unasked"
    );
}

/// The test below reaches inside the window: what it claims is not the
/// operator's to do (see it).
mod inside {
    use super::*;

    fn composer_text(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> String {
        view.read_with(cx, |view, cx| {
            view.panes[0].read(cx).composer.read(cx).text().to_string()
        })
    }

    /// Inside: with no offer drawn the operator has no door to a fresh
    /// start, so the claim that asking for one starts nothing asks the core.
    #[gpui::test]
    fn a_conversation_in_use_is_refused_and_never_forked(cx: &mut TestAppContext) {
        let (core, fake, thread) = lost_core(
            "resume-in-use",
            "thread resumed already has an active writer",
        );
        bind_production_keys(cx);
        let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
        cx.simulate_resize(gpui::size(px(1000.), px(700.)));
        tick(cx);
        cx.simulate_input(PROMPT);
        cx.simulate_keystrokes("enter");
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(5));
            tick(cx);
        }
    
        assert_eq!(composer_text(&view, cx), PROMPT, "the prompt is back");
        let shown = format!("resume-offer-{}", thread.thread().get());
        assert!(
            debug_bounds(cx, shown.clone()).is_none(),
            "no offer to start over"
        );
        let attempts = fake.resumed.borrow().len();
        view.update(cx, |view, cx| {
            assert!(view.cockpit.update(cx, |cockpit, _| cockpit.start_fresh_conversation(thread).now().is_ok()));
        });
        assert_eq!(
            fake.resumed.borrow().len(),
            attempts,
            "nothing to start over: no start of any kind"
        );
        assert!(
            fake.resumed.borrow()[1..]
                .iter()
                .all(|resume| resume.as_deref() == Some(OLD)),
            "every start after the first still asked for the old conversation: {:?}",
            fake.resumed.borrow()
        );
        assert!(fake.sent.borrow().iter().all(|text| !text.contains(PROMPT)));
    }
}

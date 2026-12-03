//! A send keeps the whole draft until the Engine admits it. Every draft here
//! is typed into the rendered Composer and sent with the production Enter
//! binding; the refusals come from the Engine's own paths.
use super::operator::Operator;
use super::*;
use ferrite_core::browser::{Document, TabId};
use ferrite_core::browser_annotations::{self, Annotation, Capture, Selection, Viewport};
use ferrite_core::draft_content::DraftContent;
use ferrite_core::drafts::Drafts;
use ferrite_core::replies::Reply;
use ferrite_core::transcript::Body;
use ferrite_reviewr::model::{Comment, Rev, Side};

pub(super) const WORDS: &str = "Please check the quoted passage";

/// A Session grown past any limit: `Some(thread)`'s only, or every one's.
struct Meter(Option<ThreadKey>);

impl ferrite_client::cockpit::RssSampler for Meter {
    fn sample(&mut self, thread: ThreadId, _: Option<u32>) -> Option<u64> {
        Some(if self.0.is_none_or(|grown| grown.thread() == thread) {
            u64::MAX
        } else {
            0
        })
    }
}

/// How a send can be refused.
#[derive(Clone, Copy, Debug)]
pub(super) enum Refusal {
    ProviderStart,
    Delivery,
}

pub(super) fn annotation(name: &str) -> Annotation {
    let root = scratch(name);
    let png = include_bytes!("../../../../ferrite-engine/tests/fixtures/browser-original.png");
    browser_annotations::retain(
        &root,
        Capture {
            document: Document {
                tab: TabId(88),
                generation: 6,
            },
            native_generation: 9,
            url: "https://example.test/page".into(),
            viewport: Viewport {
                width_css: 1.0,
                height_css: 1.0,
                device_scale: 1.0,
            },
            selection: Selection::Region {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
        },
        png,
        "Align this".into(),
        Vec::new(),
    )
    .unwrap()
}

pub(super) fn review_comment() -> Comment {
    Comment {
        file: "src/lib.rs".into(),
        side: Side::New,
        start: 3,
        end: 4,
        lines: "+let x = 1;\n+let y = 2;".into(),
        text: "Name these".into(),
        diff_anchored: true,
        rev: Rev::Worktree,
        replies: Vec::new(),
    }
}

/// The whole draft an earlier run left on a Thread: typed words, a file, a
/// quote, a review comment and a Browser annotation.
pub(super) fn whole_draft(name: &str) -> DraftContent {
    let file = scratch(&format!("{name}-file.txt"));
    std::fs::write(&file, "attached").unwrap();
    DraftContent {
        text: WORDS.into(),
        files: vec![file],
        replies: vec![Reply::new("a passage", "what about it")],
        review: vec![(&review_comment()).into()],
        annotations: vec![annotation(&format!("{name}-annotation"))],
        ..DraftContent::default()
    }
}

/// `saved`, as a run before this one left it: `content` unsent on `thread`.
pub(super) fn left(saved: &std::path::Path, thread: ThreadKey, content: DraftContent) {
    let mut drafts = Drafts::default();
    drafts.keep_thread(super::drafts::saved_here(thread), content);
    drafts.save(saved).unwrap();
}

/// A window on a Thread whose send `refusal` will refuse, the whole draft
/// in its Composer.
pub(super) fn staged(name: &str, refusal: Option<Refusal>, cx: &mut TestAppContext) -> (Operator, Fake) {
    let (mut core, fake) = cockpit(name, 1);
    match refusal {
        Some(Refusal::ProviderStart) => {
            core.watch_memory(Box::new(Meter(None)), 1);
            *fake.fail.borrow_mut() = true;
            assert_eq!(core.sweep().len(), 1, "the restart fails: no Session");
        }
        Some(Refusal::Delivery) => *fake.fail_send.borrow_mut() = true,
        None => {}
    }
    let saved = scratch(&format!("{name}-saved"));
    left(&saved, core.threads()[0], whole_draft(name));
    let op = Operator::open_saved(cx, core, &fake, &saved);
    (op, fake)
}

/// What the shown Composer holds, kind by kind, as its tray draws it.
pub(super) fn held(op: &mut Operator) -> (String, usize, usize, usize, usize) {
    (
        op.draft(),
        op.count("tray-file-"),
        op.count("cite-chip-"),
        usize::from(in_composer(op, "review-attachment")),
        usize::from(in_composer(op, "browser-annotation-attachment")),
    )
}

/// Whether the Composer draws `id`: a sent prompt draws its attachments too.
fn in_composer(op: &mut Operator, id: &str) -> bool {
    op.shows(id) && op.inside(id, "composer-block")
}

pub(super) const WHOLE: (usize, usize, usize, usize) = (1, 1, 1, 1);

const EMPTY: (&str, usize, usize, usize, usize) = ("", 0, 0, 0, 0);

/// The notices the shown Thread's transcript draws.
fn notices(op: &mut Operator) -> Vec<String> {
    op.all("notice-")
        .into_iter()
        .filter(|id| !id.starts_with("notice-row-"))
        .map(|id| op.text(&id).join(" "))
        .collect()
}

/// How many prompts the provider was sent that carry the staged words.
fn sent_words(op: &Operator) -> usize {
    op.sent().iter().filter(|text| text.contains(WORDS)).count()
}

fn refused_send_keeps_the_whole_draft(refusal: Refusal, name: &str, cx: &mut TestAppContext) {
    let (mut op, _fake) = staged(name, Some(refusal), cx);
    op.press("enter");

    let (text, files, replies, review, annotations) = held(&mut op);
    assert_eq!(text, WORDS, "{refusal:?}: the typed words are back");
    assert_eq!(
        (files, replies, review, annotations),
        WHOLE,
        "{refusal:?}: every attachment is back"
    );
    assert_eq!(sent_words(&op), 0, "{refusal:?}: nothing reached the provider");
    let notices = notices(&mut op);
    assert!(
        notices.iter().any(|line| line.contains("fail")
            || line.contains("refused")
            || line.contains("re-pick")),
        "{refusal:?}: the failure is said on the Thread: {notices:?}"
    );
}

#[gpui::test]
fn a_provider_that_will_not_start_leaves_the_draft_whole(cx: &mut TestAppContext) {
    refused_send_keeps_the_whole_draft(Refusal::ProviderStart, "send-start-refused", cx);
}

#[gpui::test]
fn a_delivery_failure_leaves_the_draft_whole(cx: &mut TestAppContext) {
    refused_send_keeps_the_whole_draft(Refusal::Delivery, "send-delivery-failed", cx);
}

#[gpui::test]
fn an_admitted_send_clears_the_draft_and_goes_once(cx: &mut TestAppContext) {
    let (mut op, _fake) = staged("send-admitted", None, cx);
    op.press("enter");
    // What left the tray has closed its place.
    op.pause();

    assert_eq!(held(&mut op), (String::new(), 0, 0, 0, 0), "the draft is gone");
    assert_eq!(sent_words(&op), 1, "the request appears once: {:?}", op.sent());
    assert_eq!(op.count("queued-"), 0, "nothing waits under the Thread");
}

#[gpui::test]
fn a_refused_draft_sends_once_after_the_cause_is_fixed(cx: &mut TestAppContext) {
    let (mut op, fake) = staged("send-retry", Some(Refusal::ProviderStart), cx);
    op.press("enter");
    assert_eq!(held(&mut op).0, WORDS);

    *fake.fail.borrow_mut() = false;
    op.press("enter");
    op.pause();

    assert_eq!(held(&mut op), (String::new(), 0, 0, 0, 0));
    assert_eq!(sent_words(&op), 1);
}

/// Two Threads, A (shown) and B, by their nav rows. A has no Session: the
/// start its next send makes waits at a gate, and fails with the words the
/// gate is sent. A holds the whole draft.
fn gated(
    name: &str,
    cx: &mut TestAppContext,
) -> (Operator, [String; 2], ferrite_core::doorbell::Sender<String>) {
    let (mut core, fake) = cockpit(name, 2);
    let threads = [core.threads()[0], core.threads()[1]];
    core.watch_memory(Box::new(Meter(Some(threads[0]))), 1);
    *fake.fail.borrow_mut() = true;
    assert_eq!(core.sweep().len(), 1, "A's restart fails: no Session");
    *fake.fail.borrow_mut() = false;
    let (gate, hold) = ferrite_core::doorbell::channel();
    *fake.start_gate.borrow_mut() = Some(hold);
    let saved = scratch(&format!("{name}-saved"));
    left(&saved, threads[0], whole_draft(name));
    let mut op = Operator::open_saved(cx, core, &fake, &saved);
    // Wide enough that the nav stands open beside the board.
    op.resize(1600., 900.);
    let rows = threads.map(|thread| format!("nav-thread-{}", thread.thread().get()));
    op.click(&rows[0]);
    (op, rows, gate)
}

/// Let the held start fail with `words`, and the window hear of it.
fn fail_start(gate: &ferrite_core::doorbell::Sender<String>, words: &str, op: &mut Operator) {
    gate.send(words.into()).unwrap();
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(5));
        op.settle();
    }
}

#[gpui::test]
fn a_held_draft_returns_to_its_thread_though_the_pane_moved_on(cx: &mut TestAppContext) {
    let (mut op, [a, b], gate) = gated("send-held-switch", cx);
    op.press("enter");
    assert_eq!(op.count("queued-"), 1, "A's send waits for its Session");
    assert_eq!(held(&mut op), (String::new(), 0, 0, 0, 0));

    op.click(&b);
    op.type_text("for B");
    op.press("enter");
    assert!(op.sent().iter().any(|text| text.contains("for B")));

    fail_start(&gate, "claude would not start", &mut op);
    assert_eq!(
        held(&mut op),
        (String::new(), 0, 0, 0, 0),
        "B's Composer is not given A's words"
    );

    op.click(&a);
    let (text, files, replies, review, annotations) = held(&mut op);
    assert_eq!(text, WORDS, "A's words are back with A: B's delivery did not settle A's send");
    assert_eq!(
        (files, replies, review, annotations),
        WHOLE,
        "so is every attachment"
    );
    assert_eq!(op.count("queued-"), 0);
}

#[gpui::test]
fn a_draft_held_when_its_pane_closes_comes_back_when_the_thread_is_shown(cx: &mut TestAppContext) {
    let (mut op, [a, b], gate) = gated("send-held-close", cx);
    op.press("enter");
    assert_eq!(op.count("queued-"), 1);

    op.press("cmd-w");
    op.click(&b);
    fail_start(&gate, "claude would not start", &mut op);

    op.click("nav-shelf-parked");
    op.click(&a);
    let (text, files, replies, review, annotations) = held(&mut op);
    assert_eq!(text, WORDS, "the draft outlives the pane");
    assert_eq!((files, replies, review, annotations), WHOLE);
    assert_eq!(op.count("queued-"), 0);
}

/// The tests below reach inside the window: what they claim is not the
/// operator's to see or do (see each).
mod inside {
    use super::*;

    /// `staged`'s window, its view at hand.
    fn staged_view<'a>(
        name: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<CockpitView>, Fake, &'a mut gpui::VisualTestContext) {
        let (core, fake) = cockpit(name, 1);
        let saved = scratch(&format!("{name}-saved"));
        left(&saved, core.threads()[0], whole_draft(name));
        let (view, cx) = window(core, &saved, cx);
        (view, fake, cx)
    }

    fn window<'a>(
        core: Cockpit,
        saved: &std::path::Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<CockpitView>, &'a mut gpui::VisualTestContext) {
        bind_production_keys(cx);
        let prefs = Preferences {
            dir: saved.to_path_buf(),
            ..Preferences::ephemeral()
        };
        let (view, cx) = add_cockpit_window(cx, |_, cx| {
            CockpitView::new_with_settings(core, Provider::Claude, prefs, cx)
        });
        cx.simulate_resize(gpui::size(px(1000.), px(700.)));
        tick(cx);
        (view, cx)
    }

    /// What the Composer holds, kind by kind.
    fn held(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> (String, usize, usize, usize, usize) {
        view.read_with(cx, |view, cx| {
            let composer = view.panes[0].read(cx).composer.read(cx);
            (
                composer.text().to_string(),
                composer.files().len(),
                composer.replies().len(),
                composer.review_comments().len(),
                composer.browser_annotations().len(),
            )
        })
    }

    fn notices(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
        view.read_with(cx, |view, cx| {
            let thread = view.panes[0].thread().unwrap();
            view.cockpit
                .read(cx)
                .thread(thread)
                .unwrap()
                .transcript()
                .blocks()
                .iter()
                .filter_map(|block| match &block.body {
                    Body::Notice(line) => Some(line.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    /// Thread 3 here and Thread 3 on a machine are two Threads: a draft held
    /// for one is handed back to it alone. Left inside: the collision needs a
    /// second machine's Thread under the same number, which this fixture's
    /// one Engine cannot hold, so the test makes the other key by hand.
    #[gpui::test]
    fn a_held_send_keeps_two_machines_threads_apart(cx: &mut TestAppContext) {
        use ferrite_core::draft_content::DraftContent;
        let (view, _fake, cx) = staged_view("send-two-machines", cx);
        view.update(cx, |view, cx| {
            let thread = view.panes[0].thread().unwrap();
            let here = thread;
            let there = ferrite_core::ThreadKey::fixture(u32::MAX, thread.thread().get());
            let draft = view.panes[0]
                .composer(cx)
                .update(cx, |composer, cx| composer.take_draft(cx));
            let (prompt, whole) = (draft.prompt().to_string(), draft.content().clone());
            view.hold_queued(there, draft);
            assert_eq!((view.sends.held(here), view.sends.held(there)), (0, 1));
            assert_eq!(
                view.recovered_content(here, prompt.clone()),
                DraftContent::from_prompt(prompt.clone()),
                "the Thread here gets only the text"
            );
            assert_eq!(view.recovered_content(there, prompt), whole);
        });
    }

    /// Left inside: only a Server link that goes quiet mid-send answers
    /// `Unconfirmed`, and this fixture's Engine is in the window's process,
    /// so the test hands the window that answer.
    #[gpui::test]
    fn an_unconfirmed_send_returns_the_draft_and_names_the_request(cx: &mut TestAppContext) {
        let (view, fake, cx) = staged_view("send-unconfirmed", cx);
        view.update(cx, |view, cx| {
            let thread = view.panes[0].thread().unwrap();
            let draft = view.panes[0]
                .composer(cx)
                .update(cx, |composer, cx| composer.take_draft(cx));
            let admission = ferrite_core::prompt_queue::Admission::Unconfirmed("no reply".into());
            assert!(!view.settle_send(thread, draft, admission, cx));
        });
        tick(cx);

        let (text, files, replies, review, annotations) = held(&view, cx);
        assert_eq!(text, WORDS);
        assert_eq!((files, replies, review, annotations), WHOLE);
        assert!(
            notices(&view, cx)
                .iter()
                .any(|line| line.contains(WORDS) && line.contains("may or may not have been sent")),
            "the notice names the request: {:?}",
            notices(&view, cx)
        );
        assert!(fake.sent.borrow().is_empty(), "nothing retried on its own");
    }

    /// Two Threads, A (shown) and B, as `gated` opens them, the view at hand.
    fn gated<'a>(
        name: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<CockpitView>, [ThreadKey; 2], ferrite_core::doorbell::Sender<String>, &'a mut gpui::VisualTestContext) {
        let (mut core, fake) = cockpit(name, 2);
        let threads = [core.threads()[0], core.threads()[1]];
        core.watch_memory(Box::new(Meter(Some(threads[0]))), 1);
        *fake.fail.borrow_mut() = true;
        assert_eq!(core.sweep().len(), 1, "A's restart fails: no Session");
        *fake.fail.borrow_mut() = false;
        let (gate, hold) = ferrite_core::doorbell::channel();
        *fake.start_gate.borrow_mut() = Some(hold);
        let saved = scratch(&format!("{name}-saved"));
        left(&saved, threads[0], whole_draft(name));
        let (view, cx) = window(core, &saved, cx);
        view.update(cx, |view, cx| view.focus_thread(threads[0], cx));
        tick(cx);
        (view, threads, gate, cx)
    }

    /// Left inside: it adds the same quote again after the send, and the
    /// driver has no verb that quotes a transcript passage yet.
    #[gpui::test]
    fn a_held_draft_comes_back_whole_beside_newer_typing(cx: &mut TestAppContext) {
        let (view, [a, _], gate, cx) = gated("send-held-typing", cx);
        cx.simulate_keystrokes("enter");
        tick(cx);
        cx.simulate_input("newer words");
        view.update(cx, |view, cx| {
            view.panes[0].composer(cx).update(cx, |composer, cx| {
                composer.reply(Reply::new("a passage", "what about it"), cx)
            });
        });

        gate.send("claude would not start".into()).unwrap();
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(5));
            tick(cx);
        }

        let pane = view.read_with(cx, |view, _| view.pane_for(a).expect("shown"));
        let (text, files, replies, review, annotations) = view.read_with(cx, |view, cx| {
            let composer = view.panes[pane].read(cx).composer.read(cx);
            (
                composer.text().to_string(),
                composer.files().len(),
                composer.replies().len(),
                composer.review_comments().len(),
                composer.browser_annotations().len(),
            )
        });
        assert_eq!(
            text,
            format!("newer words\n\n{WORDS}"),
            "the Engine hands a held prompt back behind what was typed since"
        );
        assert_eq!(
            (files, replies, review, annotations),
            WHOLE,
            "the quote typed again is not doubled"
        );
    }
}

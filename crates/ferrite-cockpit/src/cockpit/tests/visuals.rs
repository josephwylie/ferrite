//! An agent's visual in the transcript (ADR 0013): its row, its live page
//! through the engine seam (the fake engine here), its words in copy, and
//! the fallbacks when there is no engine.
use super::operator::Operator;
use super::*;
use ferrite_pane::visual::web::fake::{Call, FakeEngine};
use ferrite_pane::visual::web::Engine;

const TOOL: &str = "mcp__ferrite__show_visual";

fn visual_input(html: &str) -> serde_json::Value {
    serde_json::json!({
        "title": "Token usage",
        "caption": "Daily cost, last 30 days",
        "html": html,
    })
}

fn draft(id: &str, html: &str) -> SessionEvent {
    SessionEvent::ToolDraft {
        id: id.into(),
        name: TOOL.into(),
        input: visual_input(html),
    }
}

fn started(id: &str, html: &str) -> SessionEvent {
    SessionEvent::ToolStarted {
        id: id.into(),
        name: TOOL.into(),
        input: visual_input(html),
    }
}

fn shown(id: &str) -> SessionEvent {
    SessionEvent::ToolCompleted {
        id: id.into(),
        output: "Shown to the operator inline.".into(),
        is_error: false,
        result: ferrite_core::ToolResult::default(),
    }
}

/// The fake engine's pages opened.
fn opens(engine: &FakeEngine) -> usize {
    engine.journal().iter().filter(|call| matches!(call, Call::Open(_))).count()
}

/// A window on a Thread, 1200 × 900.
fn opened(name: &str, cx: &mut TestAppContext) -> Operator {
    let (core, fake) = cockpit(name, 1);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1200., 900.);
    op
}

/// The fake engine, installed as the app's.
fn install_fake(cx: &mut TestAppContext) -> Rc<FakeEngine> {
    let engine = Rc::new(FakeEngine::new());
    let dyn_engine: Rc<dyn Engine> = engine.clone();
    cx.update(|cx| ferrite_pane::visual::engine::Visuals::install(dyn_engine, cx));
    engine
}

#[gpui::test]
fn a_drawing_visual_reloads_as_its_html_streams(cx: &mut TestAppContext) {
    let engine = install_fake(cx);
    let mut op = opened("vis-draft", cx);
    op.hear(draft("v1", "<p>h"));
    assert!(op.shows("visual-status"), "drawing says so");
    op.hear(draft("v1", "<p>hi there"));
    op.hear(started("v1", "<p>hi there</p>"));
    let html: Vec<_> = engine
        .journal()
        .into_iter()
        .filter_map(|call| match call {
            Call::Html(html) => Some(html),
            _ => None,
        })
        .collect();
    assert_eq!(opens(&engine), 1, "one page, reloaded in place");
    assert_eq!(html, ["<p>hi there", "<p>hi there</p>"]);
}

#[gpui::test]
fn without_an_engine_the_row_says_why_and_keeps_its_fallbacks(cx: &mut TestAppContext) {
    // No engine installed: the test build has no Chromium.
    let mut op = opened("vis-none", cx);
    op.hear(started("v1", "<p>hi</p>"));
    assert!(op.shows("visual-row"));
    assert!(op.shows("visual-note"), "why there is no page");
    assert!(!op.shows("visual-frame"));
    assert!(op.shows("visual-open-in-browser"));
    assert!(op.shows("visual-copy-html"));
}

#[gpui::test]
fn copy_html_puts_the_page_on_the_clipboard(cx: &mut TestAppContext) {
    let mut op = opened("vis-copy", cx);
    op.hear(started("v1", "<p>copy me</p>"));
    op.click("visual-copy-html");
    assert_eq!(op.clipboard().as_deref(), Some("<p>copy me</p>"));
}

#[gpui::test]
fn a_visual_opens_its_page_once_however_often_it_draws(cx: &mut TestAppContext) {
    let engine = install_fake(cx);
    let (core, fake) = cockpit("vis-once", 1);
    let mut op = Operator::open(cx, core, &fake);
    op.press("cmd-alt-b");
    op.resize(720., 1400.);
    op.hear(started("v1", "<p>hi</p>"));
    op.hear(shown("v1"));
    for _ in 0..5 {
        op.settle();
    }
    assert_eq!(opens(&engine), 1, "{:?}", engine.journal());
}

/// A failed call shows no page, and nothing (the row, or the reach pass
/// pre-opening pages near the screen) keeps opening one for it.
#[gpui::test]
fn a_failed_visual_never_opens_a_page(cx: &mut TestAppContext) {
    let engine = install_fake(cx);
    let mut op = opened("vis-failed", cx);
    op.hear(started("v1", "<p>"));
    op.hear(SessionEvent::ToolCompleted {
        id: "v1".into(),
        output: "The visual did not finish rendering within 45s.".into(),
        is_error: true,
        result: ferrite_core::ToolResult::default(),
    });
    for _ in 0..5 {
        op.settle();
    }
    assert!(!op.shows("visual-frame"));
    let opens = opens(&engine);
    assert!(opens <= 1, "opened {opens} pages for a failed visual");
}

/// The test below reaches inside the window: what it claims is not the
/// operator's to read through the Operator (see it).
mod inside {
    use super::*;

    /// Inside: the page's frame is held to an absolute height (the fake
    /// page's 360 px and its frame), which is no relation between two
    /// drawn things.
    #[gpui::test]
    fn a_visual_draws_its_call_line_caption_and_live_page(cx: &mut TestAppContext) {
        let engine = install_fake(cx);
        let (core, fake) = cockpit("vis-row", 1);
        let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
        cx.simulate_resize(gpui::size(px(1200.), px(900.)));
        fake.streams.borrow()[0]
            .send(started("v1", "<p>hi</p>"))
            .unwrap();
        tick(cx);
        let row = cx.debug_bounds("visual-row").expect("a visual row");
        let frame = cx.debug_bounds("visual-frame").expect("the page's frame");
        assert!(frame.top() > row.top(), "the page hangs under its words");
        assert!(cx.debug_bounds("visual-caption").is_some());
        assert!(
            cx.debug_bounds("visual-status").is_some(),
            "checking: it says so after its title"
        );
        let opened = engine
            .journal()
            .iter()
            .any(|call| matches!(call, Call::Open(_)));
        assert!(opened, "the page opened: {:?}", engine.journal());
        // The fake page is 360 px tall, plus its 1px frame.
        assert_eq!(frame.size.height, px(362.));
    
        fake.streams.borrow()[0].send(shown("v1")).unwrap();
        tick(cx);
        assert!(
            cx.debug_bounds("visual-status").is_none(),
            "shown says nothing more"
        );
    }
}

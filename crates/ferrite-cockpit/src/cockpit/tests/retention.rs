//! Retained history at its limits. A long Thread trims its oldest turns in
//! place, keeping its transcript's text identity; a history regenerated in
//! place (a retraction replays it) leaves nothing of its old generation
//! behind in the Pane's caches.
use super::*;
use ferrite_core::activity::{
    ActivityEvent, AgentInfo, AgentKey, ExecutionEvent, Subject, TranscriptCoverage,
};

fn pump(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| {
        view.pump(cx);
        view.sync_visible_transcripts(cx);
    });
}

/// One Main turn: `bytes` of answer, then its end.
fn turn(fake: &Fake, turn: usize, bytes: usize) {
    let stream = fake.streams.borrow();
    stream[0]
        .send(SessionEvent::TextDelta {
            text: format!("turn {turn} {}\n\n", "w".repeat(bytes)),
        })
        .unwrap();
    stream[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
}

/// Main's history regenerated in place: an aside, then its retraction,
/// which the core replays the remaining history without.
fn regenerate(fake: &Fake, aside: usize) {
    let id = format!("aside-{aside}");
    for event in [
        ExecutionEvent::Text {
            text: format!("aside {aside}\n\n"),
        },
        ExecutionEvent::Retract {
            ids: vec![id.clone()],
        },
    ] {
        fake.streams.borrow()[0]
            .send(SessionEvent::Activity(ActivityEvent::MainContent {
                id: Some(id.clone()),
                event,
            }))
            .unwrap();
    }
}

fn child(fake: &Fake, name: &str) -> Subject {
    let key = AgentKey::new(Provider::Claude, "ui-fixture", name);
    let mut info = AgentInfo::new(key.clone());
    info.name = Some(name.into());
    info.parent = Some(Subject::Main);
    info.coverage = TranscriptCoverage::Live;
    for event in [
        ActivityEvent::Discovered(info),
        ActivityEvent::Content {
            key: key.clone(),
            id: Some(format!("{name}-text")),
            event: ExecutionEvent::Text {
                text: format!("{name} transcript\n\n"),
            },
        },
    ] {
        fake.streams.borrow()[0]
            .send(SessionEvent::Activity(event))
            .unwrap();
    }
    Subject::Subagent(key)
}

fn select(view: &Entity<CockpitView>, subject: Subject, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| {
        let thread = view.panes[0].thread().unwrap();
        view.select_subject_from_notice(thread, subject, cx);
    });
    tick(cx);
}

/// At its retention cap a long Thread trims its oldest turn on every
/// append. That trim must not start a new history generation: the Pane's
/// text namespace (every native text identity under it) stays put.
#[gpui::test]
fn a_transcript_at_its_retention_cap_keeps_its_text_identity_as_it_streams(
    cx: &mut TestAppContext,
) {
    let _clock = hold_wall_clock();
    // A 64 KiB cap stands in for the real 4 MiB: the trim is the same.
    let limits = ferrite_core::activity::ActivityLimits {
        content_bytes_per_subject: 64 * 1024,
        ..Default::default()
    };
    let fake = Fake::default();
    let dir = scratch("retention-cap-identity");
    let store = Store::open(&dir).unwrap().with_activity_limits(limits);
    let mut core = Cockpit::new(store, Box::new(fake.clone()));
    let thread = core
        .open(core.first_machine(), Provider::Claude, WorkspaceChoice::Main { checkout: here() })
        .unwrap();
    did_something_now(&dir, thread);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    // Past the answer the display keeps.
    for at in 0..66 {
        turn(&fake, at, 1024);
        if at % 16 == 15 {
            pump(&view, cx);
        }
    }
    for _ in 0..4 {
        pump(&view, cx);
    }
    let first = view.read_with(cx, |view, cx| {
        let thread = view.panes[0].thread().unwrap();
        plain_text(view.cockpit.read(cx).thread(thread).unwrap().transcript().blocks())
    });
    assert!(
        !first.starts_with("turn 0 "),
        "the cap trimmed the oldest turns"
    );
    let namespace = view.read_with(cx, |view, cx| view.panes[0].read(cx).text_namespace());
    let mut namespaces = std::collections::BTreeSet::new();
    for at in 66..86 {
        turn(&fake, at, 128);
        pump(&view, cx);
        namespaces.insert(view.read_with(cx, |view, cx| view.panes[0].read(cx).text_namespace()));
    }
    assert_eq!(
        namespaces,
        std::collections::BTreeSet::from([namespace]),
        "appends at the cap re-keyed the transcript"
    );
}

/// transcript-002. A Thread past its Block limit drops its oldest Blocks;
/// the transcript says its first row is not the Thread's first, and the row
/// gives back the whole conversation from the log, first prompt included.
#[gpui::test]
fn a_thread_past_its_cap_says_where_its_history_starts_and_copies_all_of_it(
    cx: &mut TestAppContext,
) {
    let _clock = hold_wall_clock();
    let limits = ferrite_core::activity::ActivityLimits {
        blocks_per_subject: 12,
        ..Default::default()
    };
    let fake = Fake::default();
    let dir = scratch("retention-earlier-history");
    let store = Store::open(&dir).unwrap().with_activity_limits(limits);
    let mut core = Cockpit::new(store, Box::new(fake.clone()));
    let thread = core
        .open(core.first_machine(), Provider::Claude, WorkspaceChoice::Main { checkout: here() })
        .unwrap();
    did_something_now(&dir, thread);
    assert_eq!(core.send(thread, "the very first question".into()).now().unwrap(), ferrite_core::prompt_queue::Admission::Delivered);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(900.)));
    pump(&view, cx);
    assert!(
        debug_bounds(cx, "earlier-boundary".to_string()).is_none(),
        "a Thread that fits says nothing"
    );

    for at in 0..30 {
        turn(&fake, at, 8);
        pump(&view, cx);
    }
    for _ in 0..4 {
        pump(&view, cx);
    }
    let kept = view.read_with(cx, |view, cx| {
        plain_text(view.cockpit.read(cx).thread(thread).unwrap().transcript().blocks())
    });
    assert!(!kept.contains("the very first question"), "the cap dropped it");
    assert!(
        debug_bounds(cx, "earlier-boundary".to_string()).is_some(),
        "the first row says earlier messages are not shown"
    );

    let at = bounds(cx, "earlier-copy".to_string());
    cx.simulate_click(at.center(), gpui::Modifiers::none());
    cx.executor().run_until_parked();
    tick(cx);
    let copied = clipboard(cx).expect("the action copied");
    assert!(copied.contains("> the very first question"), "{copied}");
    assert!(copied.contains("turn 29 "), "and the newest turn too");
}

/// ⌘-click routes and laid-out link boxes belong to live transcripts. A
/// history regenerated in place re-keys its transcript; the old key's
/// entries go with it. A Subject switch keeps the hidden Subject's own.
#[gpui::test]
fn path_scopes_follow_live_transcripts_not_every_history_generation(cx: &mut TestAppContext) {
    let (core, fake, workspace) = bound_cockpit("retention-path-scopes", Provider::Claude);
    let file = workspace.join("docs").join("guide.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "guide\n").unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1200.), px(600.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "Before [guide](docs/guide.md:12) after.\n\n".into(),
        })
        .unwrap();
    tick(cx);
    let generation = view.read_with(cx, |view, cx| view.panes[0].read(cx).generation);
    for aside in 0..6 {
        regenerate(&fake, aside);
        tick(cx);
    }
    assert_ne!(
        view.read_with(cx, |view, cx| view.panes[0].read(cx).generation),
        generation,
        "each retraction regenerated Main's history"
    );
    let main = view.read_with(cx, |view, cx| view.panes[0].read(cx).text_namespace());
    assert_eq!(
        cx.update(|_, cx| ferrite_pane::file_links::scopes(cx)),
        vec![main.clone()],
        "only the live transcript routes ⌘-click"
    );

    // A Subject switch, there and back, prunes nothing.
    let atlas = child(&fake, "Atlas");
    tick(cx);
    select(&view, atlas, cx);
    let child = view.read_with(cx, |view, cx| view.panes[0].read(cx).text_namespace());
    let both = {
        let mut both = vec![main.clone(), child];
        both.sort();
        both
    };
    assert_eq!(
        cx.update(|_, cx| ferrite_pane::file_links::scopes(cx)),
        both
    );
    select(&view, Subject::Main, cx);
    assert_eq!(
        cx.update(|_, cx| ferrite_pane::file_links::scopes(cx)),
        both
    );

    // ⌘-click on the live transcript's link still opens its reader (the
    // reader opens in the active window).
    cx.update(|window, _| window.activate_window());
    let card = debug_bounds(cx, format!("file-attachment-{}", file.display()))
        .or_else(|| debug_bounds(cx, "inline-file".to_string()))
        .expect("the link is laid out");
    cx.simulate_click(card.center(), gpui::Modifiers::secondary_key());
    tick(cx);
    assert_eq!(cx.opened_url(), None, "not handed to the system");
    assert_eq!(
        view.read_with(cx, |view, cx| view.tools.files.read(cx).active_path(view.panes[0].thread().unwrap())),
        Some(file),
        "the transcript's ⌘-click opened its reader"
    );
}

/// Native text built for a Subject's older history generation can never be
/// drawn again: a regenerated history releases it from the Pane's cache.
#[gpui::test]
fn the_text_cache_releases_a_subjects_older_history_generations(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("retention-text-cache", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "Main's answer stays.\n\n".into(),
        })
        .unwrap();
    tick(cx);
    for aside in 0..6 {
        regenerate(&fake, aside);
        tick(cx);
    }
    let (namespace, ids) = view.read_with(cx, |view, cx| {
        (
            view.panes[0].read(cx).text_namespace(),
            view.panes[0].read(cx).rich.cached_ids(),
        )
    });
    let current = format!("-{namespace}-");
    let main: Vec<_> = ids.iter().filter(|id| id.contains("-main-")).collect();
    assert!(
        main.iter().any(|id| id.starts_with("markdown-")),
        "the live answer is cached"
    );
    assert!(
        main.iter().all(|id| id.contains(&current)),
        "older generations still cached: {main:?}"
    );
}

/// The agent takes back something it said, which makes Main's history anew
/// and draws every answer afresh, a long one some frames after its row. A
/// reader who had scrolled up stays at what they were reading.
#[gpui::test]
fn a_reader_stays_put_when_the_history_is_made_anew(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("retention-reader", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(700.)));
    for _ in 0..3 {
        let text = (0..60).map(|at| format!("Paragraph {at} about tides, harbours and ropes, which pads the answer out.\n\n")).collect();
        for event in [
            SessionEvent::TextDelta { text },
            SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None },
        ] {
            fake.streams.borrow()[0].send(event).unwrap();
        }
        tick(cx);
    }
    fake.streams.borrow()[0].send(SessionEvent::TextDelta { text: "More to come.\n\n".into() }).unwrap();
    tick(cx);
    let transcript = view.read_with(cx, |view, cx| view.panes[0].read(cx).transcript().unwrap());
    let scroll = transcript.read_with(cx, |transcript, _| transcript.scroll().clone());
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: scroll.bounds().center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(900.))),
        ..Default::default()
    });
    tick(cx);
    assert!(!scroll.is_following_tail(), "the premise: scrolled up");
    let reading = scroll.list_state().logical_scroll_top();
    regenerate(&fake, 0);
    for _ in 0..6 {
        tick(cx);
    }
    assert!(!scroll.is_following_tail(), "not taken to the end");
    let now = scroll.list_state().logical_scroll_top();
    assert_eq!(now.item_ix, reading.item_ix);
    assert!((now.offset_in_item - reading.offset_in_item).abs() < px(1.), "{reading:?} -> {now:?}");
}

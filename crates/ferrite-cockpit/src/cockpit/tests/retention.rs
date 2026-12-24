//! Retained history at its limits. A long Thread trims its oldest turns in
//! place, keeping its transcript's text identity; a history regenerated in
//! place (a retraction replays it) leaves nothing of its old generation
//! behind in the Pane's caches.
use super::*;
use ferrite_core::activity::{
    ActivityEvent, AgentInfo, AgentKey, ExecutionEvent, Subject, TranscriptCoverage,
};
use ferrite_core::activity::DRAWN;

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

/// The words of the rows a Pane draws of `thread`.
fn drawn(view: &Entity<CockpitView>, thread: ThreadKey, cx: &mut gpui::VisualTestContext) -> String {
    view.read_with(cx, |view, cx| {
        drawn_text(&view.cockpit.read(cx).thread(thread).unwrap())
    })
}

fn select(view: &Entity<CockpitView>, subject: Subject, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| {
        let thread = view.panes[0].thread().unwrap();
        view.select_subject_from_notice(thread, subject, cx);
    });
    tick(cx);
}

/// A Thread with more rows than a Pane draws loses its oldest on every
/// append. That must not start a new history generation: the Pane's
/// text namespace (every native text identity under it) stays put.
#[gpui::test]
fn a_transcript_at_its_retention_cap_keeps_its_text_identity_as_it_streams(
    cx: &mut TestAppContext,
) {
    let _clock = hold_wall_clock();
    let fake = Fake::default();
    let dir = scratch("retention-cap-identity");
    let store = Store::open(&dir).unwrap();
    let mut core = Cockpit::new(store, Box::new(fake.clone()));
    let thread = core
        .open(core.first_machine(), Provider::Claude, WorkspaceChoice::Main { checkout: here() })
        .unwrap();
    did_something_now(&mut core, thread);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let past = 2 * DRAWN;
    for at in 0..past {
        turn(&fake, at, 64);
        if at % 16 == 15 {
            pump(&view, cx);
        }
    }
    for _ in 0..4 {
        pump(&view, cx);
    }
    assert!(!drawn(&view, thread, cx).contains("turn 0 "), "the oldest turns went");
    let namespace = view.read_with(cx, |view, cx| view.panes[0].read(cx).text_namespace());
    let mut namespaces = std::collections::BTreeSet::new();
    for at in past..past + 20 {
        turn(&fake, at, 128);
        pump(&view, cx);
        namespaces.insert(view.read_with(cx, |view, cx| view.panes[0].read(cx).text_namespace()));
    }
    assert_eq!(
        namespaces,
        std::collections::BTreeSet::from([namespace]),
        "appends re-keyed the transcript"
    );
}

/// transcript-002. A Thread with more rows than a Pane draws shows its last,
/// and says that there is more as the reader comes to the first of those: more
/// comes, until it is the Thread's first. Its conversation is copied whole.
#[gpui::test]
fn a_thread_longer_than_is_drawn_is_read_to_its_start_and_copied_whole(
    cx: &mut TestAppContext,
) {
    let _clock = hold_wall_clock();
    let fake = Fake::default();
    let dir = scratch("retention-earlier-history");
    let store = Store::open(&dir).unwrap();
    let mut core = Cockpit::new(store, Box::new(fake.clone()));
    let thread = core
        .open(core.first_machine(), Provider::Claude, WorkspaceChoice::Main { checkout: here() })
        .unwrap();
    did_something_now(&mut core, thread);
    assert_eq!(core.send(thread, "the very first question".into()).now().unwrap(), ferrite_core::prompt_queue::Admission::Delivered);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(900.)));
    pump(&view, cx);
    assert!(
        debug_bounds(cx, "earlier-boundary".to_string()).is_none(),
        "a Thread that fits says nothing"
    );

    for at in 0..2 * DRAWN {
        turn(&fake, at, 8);
    }
    for _ in 0..4 {
        pump(&view, cx);
    }
    super::older_rows::open_again(&view, thread, cx);
    assert!(!drawn(&view, thread, cx).contains("the very first question"), "it is not drawn");
    let transcript = view.read_with(cx, |view, cx| view.panes[0].read(cx).transcript().unwrap());
    until(cx, |cx| {
        let to_the_top = |cx: &mut gpui::VisualTestContext| transcript.update(cx, |transcript, cx| {
            transcript.scroll_to(ferrite_pane::transcript::ScrollTarget::Top, cx)
        });
        to_the_top(cx);
        tick(cx);
        drawn(&view, thread, cx).contains("the very first question")
            && debug_bounds(cx, "earlier-boundary".to_string()).is_none()
    });

    view.update(cx, |view, cx| view.copy_transcript(thread, cx));
    until(cx, |cx| clipboard(cx).is_some());
    let copied = clipboard(cx).expect("it is copied");
    assert!(copied.contains("> the very first question"), "{copied}");
    assert!(copied.contains(&format!("turn {} ", 2 * DRAWN - 1)), "and the newest turn too");
}

/// A turn that says more than one page holds ends on another page than its
/// prompt is on. What acts on the prompt finds it all the same, and no text
/// that shows becomes another.
#[gpui::test]
fn a_prompt_on_an_older_page_is_sent_again(cx: &mut TestAppContext) {
    let (mut core, fake, _workspace) = bound_cockpit("retention-older-prompt", Provider::Claude);
    let thread = core.threads()[0];
    core.send(thread, "say a lot".into()).now().unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let namespace = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.panes[0].read(cx).text_namespace())
    };
    let before = namespace(cx);
    let say = |event| fake.streams.borrow()[0].send(event).unwrap();
    for at in 0..6 {
        say(SessionEvent::TextDelta { text: format!("{}\n\n", "w".repeat(1 << 20)) });
        let (id, name) = (format!("call-{at}"), "Bash".to_string());
        say(SessionEvent::ToolStarted { id: id.clone(), name, input: serde_json::json!({}) });
        let result = ferrite_core::ToolResult::Opaque;
        say(SessionEvent::ToolCompleted { id, output: "ok".into(), is_error: false, result });
        pump(&view, cx);
    }
    say(SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Error("no".into()), cost_usd: None });
    for _ in 0..4 {
        pump(&view, cx);
    }
    view.read_with(cx, |view, cx| {
        let open = view.cockpit.read(cx).thread(thread).unwrap();
        assert!(!plain_text(open.transcript().blocks()).contains("say a lot"), "one page holds it all");
    });
    assert_eq!(namespace(cx), before);
    view.update(cx, |view, cx| view.retry_failed_turn(thread, cx));
    let began = std::time::Instant::now();
    until(cx, |cx| {
        let sent = fake.sent.borrow().iter().filter(|prompt| prompt.contains("say a lot")).count();
        let last = view.read_with(cx, |view, cx| view.cockpit.read(cx).thread(thread).map(|open| open.transcript().blocks().iter().rev().take(3).map(|row| format!("{:?}", row.body).chars().take(120).collect::<String>()).collect::<Vec<_>>()));
        eprintln!("DBG {:?} {sent} {last:?}", began.elapsed());
        assert!(began.elapsed().as_secs() < 30);
        sent == 2
    });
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

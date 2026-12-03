//! What a turn leaves to read: a page it wrote, shown beside the
//! transcript in the Panel — its title menu, expand and × — and, with no
//! engine in this build, the "can't show" note with the browser a click
//! away; a local server in the Thread's browser; a findings call's card;
//! a running command's output.

use super::*;

/// A write call that made `path` from nothing.
fn wrote(stream: &ferrite_core::doorbell::Sender<SessionEvent>, id: &str, path: &str, line: &str) {
    stream
        .send(SessionEvent::ToolStarted {
            id: id.into(),
            name: "Write".into(),
            input: serde_json::json!({ "file_path": path }),
        })
        .unwrap();
    stream
        .send(SessionEvent::ToolCompleted {
            id: id.into(),
            output: "created".into(),
            is_error: false,
            result: ferrite_core::ToolResult::FileEdit {
                path: path.into(),
                hunks: vec![ferrite_core::Hunk {
                    old_start: 0,
                    old_lines: 0,
                    new_start: 1,
                    new_lines: 1,
                    lines: vec![format!("+{line}")],
                    section: None,
                }],
            },
        })
        .unwrap();
}

/// A turn that wrote `notes.md` and `site/index.html` and named a local
/// server, finished, in a 1600 × 900 window.
fn turn<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (
    Entity<CockpitView>,
    std::path::PathBuf,
    &'a mut gpui::VisualTestContext,
) {
    let (core, fake, workspace) = bound_cockpit(name, Provider::Claude);
    std::fs::create_dir_all(workspace.join("site")).unwrap();
    std::fs::write(workspace.join("notes.md"), "# Notes\n").unwrap();
    std::fs::write(
        workspace.join("site/index.html"),
        "<html><head><title>Sales report</title></head><body>Q3</body></html>",
    )
    .unwrap();
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    let streams = fake.streams.borrow();
    wrote(&streams[0], "write-notes", "notes.md", "# Notes");
    wrote(
        &streams[0],
        "write-page",
        "site/index.html",
        "<title>Sales report</title>",
    );
    streams[0]
        .send(SessionEvent::TextDelta {
            text: "Wrote the report; the dev server is at http://localhost:5173/.".into(),
        })
        .unwrap();
    streams[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    drop(streams);
    tick(cx);
    (view, workspace, cx)
}

fn menu_labels(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        view.context_menu()
            .map(|menu| {
                menu.rows
                    .iter()
                    .flatten()
                    .map(|(item, _)| item.label.to_string())
                    .collect()
            })
            .unwrap_or_default()
    })
}

#[gpui::test]
fn a_page_opens_beside_the_transcript(cx: &mut TestAppContext) {
    let (view, workspace, cx) = turn("output-page", cx);
    hide_panel(&view, cx);
    let page = workspace.join("site/index.html");
    view.update_in(cx, |view, window, cx| {
        view.panes[0].preview(cx).open_page(PageSource::File(page.clone()), window)
    });
    tick(cx);
    let source = view.read_with(cx, |view, cx| {
        view.panes[0]
            .read(cx).preview
            .document()
            .and_then(|document| document.page().map(|page| page.source().clone()))
    });
    assert_eq!(source, Some(PageSource::File(page)));
    let panel = cx.debug_bounds("panel").expect("the page shows the Panel");
    let title = cx
        .debug_bounds("preview-page-title")
        .expect("the head names the page by its title");
    assert!(panel.contains(&title.center()));
    // No engine in a test build: the "can't show" note, the browser a
    // click away.
    assert!(cx.debug_bounds("preview-unshown").is_some());
    assert!(cx.debug_bounds("preview-open-in-browser").is_some());

    // Its title's menu.
    cx.simulate_click(title.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(
        menu_labels(&view, cx),
        ["Reload", "Open in browser", "Copy path"]
    );
    view.update(cx, |view, cx| {
        view.close_popup(cx);
    });
    tick(cx);

    // Maximize: the Panel takes all the board can give, and back.
    let wide = f32::from(panel.size.width);
    let expand = cx.debug_bounds("panel-maximize").expect("a maximize door");
    cx.simulate_click(expand.center(), gpui::Modifiers::none());
    tick(cx);
    let expanded = f32::from(cx.debug_bounds("panel").unwrap().size.width);
    use ferrite_ui::theme::DOCK_THREAD_MIN_W;
    assert!(cx.debug_bounds("nav-column").is_none(), "the nav folds");
    let most = 1600. - 2. * ferrite_ui::theme::WINDOW_PAD - DOCK_THREAD_MIN_W;
    assert!(expanded > wide, "expanded is wider: {expanded} vs {wide}");
    assert!((expanded - most).abs() < 1., "{expanded} vs {most}");
    let expand = cx.debug_bounds("panel-restore").unwrap();
    cx.simulate_click(expand.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(
        f32::from(cx.debug_bounds("panel").unwrap().size.width),
        wide
    );

    // Closing its tab closes the page.
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let page = crate::cockpit::surfaces::SurfaceId::File(workspace.join("site/index.html"));
    assert!(panel_tabs(&view, thread, cx).0.contains(&page), "the page is a File tab");
    view.update(cx, |view, cx| view.close_surface(thread, &page, cx));
    tick(cx);
    assert!(!panel_tabs(&view, thread, cx).0.contains(&page));
    assert!(cx.debug_bounds("preview-page-title").is_none());
}

#[gpui::test]
fn a_local_server_uses_the_thread_browser_preview(cx: &mut TestAppContext) {
    let (view, _, cx) = turn("output-address-card", cx);
    hide_panel(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.panes[0].preview(cx).open_page(PageSource::Address("http://localhost:5173/".into()), window)
    });
    tick(cx);
    assert!(cx.debug_bounds("browser-preview").is_some(), "local addresses use the browser controls");
    assert!(cx.debug_bounds("preview-page").is_none(), "the sealed HTML host is reserved for files");
    assert!(cx.debug_bounds("panel-maximize").is_some(), "the Panel's one maximize");
}

/// A settled `ReportFindings` call, opened, draws its findings grouped by
/// file (HD70); a failed one draws none and stays a failure.
#[gpui::test]
fn a_settled_findings_call_draws_its_findings_by_file(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("findings-card", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    let stream = fake.streams.borrow()[0].clone();
    stream
        .send(SessionEvent::ToolStarted {
            id: "review".into(),
            name: "ReportFindings".into(),
            input: serde_json::json!({ "findings": [
                { "file": "a.rs", "line": 2, "summary": "Divides by zero", "failure_scenario": "main panics", "verdict": "CONFIRMED" },
                { "file": "a.rs", "line": 9, "summary": "Indexes an empty Vec", "failure_scenario": "main panics" },
                { "file": "b.rs", "summary": "Leaks a handle", "failure_scenario": "fds run out" },
            ]}),
        })
        .unwrap();
    stream
        .send(SessionEvent::ToolCompleted {
            id: "review".into(),
            output: "3 findings reported.".into(),
            is_error: false,
            result: ferrite_core::ToolResult::Opaque,
        })
        .unwrap();
    stream.send(SessionEvent::TextDelta { text: "Done.\n\n".into() }).unwrap();
    tick(cx);
    view.update(cx, |view, cx| {
        view.panes[0].update(cx, |pane, _| pane.toggle_tool(&pane::DisclosureId::Tool("review".into())));
        cx.notify();
    });
    tick(cx);
    assert!(cx.debug_bounds("findings").is_some(), "the card is drawn");
}

/// A foreground command still running shows what it has printed so far when
/// its row is opened (TR10), and keeps filling as more arrives.
#[gpui::test]
fn a_running_command_opens_onto_its_output_so_far(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("live-output", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    let stream = fake.streams.borrow()[0].clone();
    stream
        .send(SessionEvent::ToolStarted {
            id: "build".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "cargo build" }),
        })
        .unwrap();
    stream
        .send(SessionEvent::ToolOutputDelta { id: "build".into(), text: "Compiling a\n".into() })
        .unwrap();
    tick(cx);
    open_live(cx);
    view.update(cx, |view, cx| {
        view.panes[0].update(cx, |pane, _| pane.toggle_tool(&pane::DisclosureId::Tool("build".into())));
        cx.notify();
    });
    tick(cx);
    let before = cx.debug_bounds("tool-output").expect("the output so far").size.height;
    stream
        .send(SessionEvent::ToolOutputDelta { id: "build".into(), text: "Compiling b\nCompiling c\n".into() })
        .unwrap();
    tick(cx);
    let after = cx.debug_bounds("tool-output").expect("still shown").size.height;
    assert!(after > before, "it fills as output arrives: {before:?} -> {after:?}");
}

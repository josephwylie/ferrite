//! Settings › Projects in the window (`ferrite_settings::projects` has the
//! page's own tests, with its confirm, Cancel, a Project with a Thread at
//! work and a removal still being answered): a confirmed Remove deletes
//! every Thread that records the Project, one whose log no longer reads
//! too, then the Project; a Thread delete that cannot finish keeps the
//! Project, says so on its row, and a later press removes what is left.

use super::*;

/// Where `name`'s Cockpit keeps its Threads (`cockpit`'s store).
fn store(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("ferrite-view-{}-{name}", std::process::id()))
}

/// `cockpit(name, 1)`, and the Project `atlas` with two parked Threads.
fn with_atlas(name: &str) -> (Cockpit, ProjectKey, [ThreadKey; 2]) {
    let (mut core, _fake) = cockpit(name, 1);
    let atlas = scratch(&format!("{name}-atlas")).join("atlas");
    std::fs::create_dir_all(&atlas).unwrap();
    let threads = [0, 1].map(|_| {
        core.open(
            core.first_machine(),
            Provider::Claude,
            WorkspaceChoice::Main {
                checkout: atlas.clone(),
            },
        )
        .unwrap()
    });
    let project = core.project_of(threads[0]).expect("atlas is a Project");
    for thread in threads {
        core.park(thread).now().unwrap();
    }
    (core, project, threads)
}

/// Settings open on its Projects page.
fn open_projects(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    view.update(cx, |view, cx| {
        view.show_settings(cx);
    });
    tick(cx);
    press(cx, "settings-page-projects");
}

fn press(cx: &mut gpui::VisualTestContext, selector: &str) {
    let at = debug_bounds(cx, selector.to_string()).unwrap_or_else(|| panic!("nothing drawn as {selector}"));
    cx.simulate_click(at.center(), gpui::Modifiers::none());
    tick(cx);
}

/// The words drawn as `selector`.
fn text(cx: &mut gpui::VisualTestContext, selector: &str) -> String {
    cx.update(|window, _| window.debug_text(selector))
        .unwrap_or_default()
        .join(" ")
}

/// `project`'s place on the page.
fn row(view: &Entity<CockpitView>, project: ProjectKey, cx: &mut gpui::VisualTestContext) -> Option<usize> {
    view.read_with(cx, |view, cx| {
        view.projects_inputs(cx)
            .iter()
            .position(|listed| listed.key == project)
    })
}

/// A Project with parked Threads, one whose log no longer reads: after
/// the first confirm it is gone and so are they, from the window and from
/// the store. Another Project and its Thread stay.
#[gpui::test]
fn a_project_goes_with_its_parked_threads_after_the_confirm(cx: &mut TestAppContext) {
    let name = "projects-remove";
    let (core, atlas, parked) = with_atlas(name);
    let open = core.threads()[0];
    let home = core.project_of(open).unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    open_projects(&view, cx);
    let at = row(&view, atlas, cx).expect("atlas is listed");
    let count = format!("project-count-{at}");
    assert_eq!(text(cx, &count), "2 threads");
    let damaged = store(name).join(parked[1].thread().to_string()).join("log.jsonl");
    std::fs::write(&damaged, "not a log\n").unwrap();

    press(cx, &format!("project-remove-{at}"));
    assert_eq!(text(cx, &format!("project-confirm-{at}")), "Delete 2 threads");
    press(cx, &format!("project-confirm-{at}"));
    tick(cx);
    view.read_with(cx, |view, cx| {
        let cockpit = view.cockpit.read(cx);
        assert!(cockpit.project(atlas).is_none(), "the Project is gone");
        assert!(parked.iter().all(|thread| !cockpit.known_threads().contains(thread)), "and so are its Threads");
        assert!(cockpit.project(home).is_some(), "another Project stays");
        assert_eq!(cockpit.threads(), vec![open], "with its Thread");
        assert_eq!(view.nav_notice.text(), None);
    });
    for thread in parked {
        let files = store(name).join(thread.thread().to_string());
        assert!(!files.exists(), "{} is gone from the store", files.display());
    }
    assert_eq!(row(&view, atlas, cx), None);
    assert!(!text(cx, "settings-card").contains("atlas"), "the page no longer lists it");
}

/// A Thread whose files another program holds cannot be deleted: the
/// Project keeps its row, with the Thread that went no longer counted, and
/// the page says so in one plain line under that row until it is pressed
/// again. Once the files are let go, the next press removes the rest.
#[gpui::test]
fn a_refused_thread_delete_is_said_on_the_projects_row(cx: &mut TestAppContext) {
    let name = "projects-refused";
    let (core, atlas, parked) = with_atlas(name);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    open_projects(&view, cx);
    let at = row(&view, atlas, cx).expect("atlas is listed");
    let count = format!("project-count-{at}");
    let refusal = format!("project-refusal-{at}");
    assert_eq!(text(cx, &count), "2 threads");
    let held = ferrite_engine::store::Pinned::new(&store(name), parked[1].thread()).unwrap();
    let log = store(name).join(parked[1].thread().to_string()).join("log.jsonl");

    press(cx, &format!("project-remove-{at}"));
    press(cx, &format!("project-confirm-{at}"));
    tick(cx);
    view.read_with(cx, |view, cx| {
        let cockpit = view.cockpit.read(cx);
        assert!(cockpit.project(atlas).is_some(), "the Project stays");
        assert!(!cockpit.known_threads().contains(&parked[0]), "the first went");
        assert!(cockpit.known_threads().contains(&parked[1]));
        assert_eq!(view.nav_notice.text(), None, "said on the page, not behind it");
    });
    assert!(log.exists(), "the held Thread's files stay");
    assert_eq!(row(&view, atlas, cx), Some(at));
    assert_eq!(text(cx, &refusal), "1 thread could not be deleted.");
    assert_eq!(text(cx, &count), "1 thread");

    drop(held);
    press(cx, &format!("project-remove-{at}"));
    assert!(debug_bounds(cx, refusal).is_none(), "pressed again, the reason goes");
    assert_eq!(text(cx, &format!("project-confirm-{at}")), "Delete 1 thread");
    press(cx, &format!("project-confirm-{at}"));
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.cockpit.read(cx).project(atlas).is_none(), "the next press removes it");
    });
    assert!(!log.exists());
}

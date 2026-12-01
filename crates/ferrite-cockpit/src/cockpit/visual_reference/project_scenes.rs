//! Settings › Projects (`ferrite_settings::projects`): about ten Projects,
//! most with parked Threads, two with Threads at work and one with none;
//! the page with one row asking for its confirm; and the page once that
//! Project went with its Threads. Seeded like the rest: nothing of the
//! operator's.

use ferrite_core::provider::Provider;
use ferrite_settings::projects::ProjectsEvent;
use ferrite_ui::frame::settings::{Control, PageKey, ProjectAction, ProjectRow};

use super::{Scene, Setup};

/// Every state this module draws, at the app size.
pub(super) const STATES: &[&str] = &[
    "settings-projects",
    "settings-projects-confirm",
    "settings-projects-removed",
];

pub(super) fn handles(state: &str) -> bool {
    STATES.contains(&state)
}

/// The Project the confirm and the removal are about.
const REMOVED: &str = "production-scheduling";

pub(super) fn build(state: &str) -> (Scene, Setup) {
    let scene = projects();
    let state = state.to_string();
    let setup: Setup = Box::new(move |view, window, cx| {
        // Seeded, so opening never probes the operator's CLIs.
        view.environment.cli_versions =
            Some(("2.3.1 (Claude Code)".into(), "codex-cli 0.61.0".into()));
        view.toggle_settings(cx);
        let Some(settings) = view.settings_sheet(cx) else {
            return;
        };
        settings.update(cx, |settings, cx| settings.show(PageKey::Projects, cx));
        let page = settings.read(cx).projects().clone();
        match state.as_str() {
            // Its Remove pressed, once the page can read the window.
            "settings-projects-confirm" => window.defer(cx, move |window, cx| {
                let groups = page.update(cx, |page, cx| page.groups(cx));
                let ask = groups
                    .into_iter()
                    .flat_map(|group| group.rows)
                    .find_map(|row| match row.control {
                        Control::Project(ProjectRow {
                            action: ProjectAction::Remove { ask, .. },
                            ..
                        }) if row.title.as_ref() == REMOVED => Some(ask),
                        _ => None,
                    });
                if let Some(ask) = ask {
                    ask(window, cx);
                }
            }),
            "settings-projects-removed" => {
                let removed = view
                    .projects_inputs(cx)
                    .into_iter()
                    .find(|listed| listed.title.as_ref() == REMOVED);
                if let Some(listed) = removed {
                    page.update(cx, |_, cx| cx.emit(ProjectsEvent::Remove(listed.key)));
                }
            }
            _ => {}
        }
    });
    (scene, setup)
}

/// Ten Projects: each name with how many of its Threads are parked and how
/// many work.
fn projects() -> Scene {
    let mut scene = Scene::new("settings-projects");
    for (name, parked, working) in [
        ("ferrite", 6, 3),
        (REMOVED, 12, 0),
        ("InvoiceMate", 8, 0),
        ("routemate", 5, 0),
        ("chess-coach", 2, 1),
        ("flavorlab-site", 3, 0),
        ("swarmdeck", 2, 0),
        ("ferrite-oneshot-8524-3", 1, 0),
        ("atlas-notes", 1, 0),
        ("scratchpad", 0, 0),
    ] {
        let dir = scene.project(name);
        for _ in 0..parked {
            let (thread, feed) = scene.open(Provider::Codex, &dir, "");
            let _ = scene.core.send(thread, "Tidy up the README.".into());
            feed.boot(Provider::Codex, 20_000).text("Done.").end(0.01);
            scene.core.pump();
            scene.core.park(thread).now().expect("park fixture Thread");
        }
        for _ in 0..working {
            let (thread, feed) = scene.open(Provider::Claude, &dir, "");
            let _ = scene.core.send(thread, "Run the checks.".into());
            feed.boot(Provider::Claude, 40_000).text("Running them now.");
        }
        if parked + working == 0 {
            let here = scene.core.this_computer().expect("this computer");
            scene
                .core
                .register_project(here, &dir)
                .now()
                .expect("register fixture Project");
        }
    }
    scene.core.pump();
    scene
}

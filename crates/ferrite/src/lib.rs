// Ferrite: the window, its frame and the pump behind it. The binary
// (`main.rs`) dispatches the headless commands and calls `launch`; the
// Cockpit the window shows is `ferrite_cockpit`'s, in the frame
// `ferrite_frame` draws (ADR 0035).
#[cfg(test)]
#[path = "../../ferrite-core/src/test_temp.rs"]
mod test_temp;

/// The demo's flags, when this build has the demo (`demo`), else their
/// refusal.
#[cfg(feature = "demo")]
mod demo;
#[cfg(not(feature = "demo"))]
mod demo {
    use ferrite_client::cockpit::Cockpit;
    use ferrite_core::provider::Provider;

    /// The demo a build without it never runs.
    pub(crate) enum Demo {}

    impl Demo {
        /// None: asked for, the demo is refused as a wrong command line is.
        pub(crate) fn from_args(args: &[String]) -> Option<Self> {
            if let Some(flag) = super::demo_flag(args) {
                eprintln!("ferrite: {}", refusal(flag));
                std::process::exit(2);
            }
            None
        }

        pub(crate) fn cockpit(&self, _: std::path::PathBuf) -> Cockpit {
            match *self {}
        }

        pub(crate) fn seed(&self, _: &mut Cockpit, _: Provider) {
            match *self {}
        }
    }

    /// Why `flag` is refused: the demo's Engine is a fixture, which a
    /// released app never compiles (ADR 0049).
    pub(crate) fn refusal(flag: &str) -> String {
        format!("{flag} is the demo's, and this build has no demo: run `cargo run -p ferrite --features demo -- {flag}`")
    }
}
mod entry;
mod github_images;
mod menus;
#[cfg(any(feature = "headless", test))]
mod run_credentials;
#[cfg(all(windows, feature = "cef"))]
mod windows_bootstrap;

pub use entry::run;

use ferrite_cockpit::{cockpit, cockpit_window, ferrite_update, machines};
use ferrite_pane::visual;
use ferrite_ui::keymap::{Hide, HideOthers, Minimize, Quit, ShowAll, Zoom};
use ferrite_ui::{frame, icons, keymap, motion, platform_text, register_fonts, theme};

use ::gpui as kit;
use ::gpui::*;
use ferrite_client::cockpit::Cockpit;
use ferrite_core::server::{settings_dir, store_dir};
use ferrite_core::settings::Settings;
use ferrite_core::checkout::WorkspaceBinding;
use ferrite_core::provider::Provider;
use ferrite_core::window_frame;
use ferrite_core::ThreadKey;

use cockpit::CockpitView;
use ferrite_core::settings::SessionDefaults;

/// Transcript Markdown can show remote images (`![alt](https://…)`); GPUI
/// loads them through the application's HTTP client, whose default refuses
/// every request.
fn http_client() -> std::sync::Arc<dyn gpui::http_client::HttpClient> {
    let agent = concat!("Ferrite/", env!("CARGO_PKG_VERSION"));
    let client = reqwest_client::ReqwestClient::user_agent(agent)
        .unwrap_or_else(|_| reqwest_client::ReqwestClient::new());
    std::sync::Arc::new(github_images::GitHubImages::new(std::sync::Arc::new(client)))
}

/// GPUI defaults to hiding the OS pointer whenever a key is typed. In a
/// dense cockpit that reads as a flash whenever the pointer is resting over
/// the Composer, so Ferrite keeps pointer visibility under the operator's
/// direct control instead: it moves when the mouse moves and never flickers
/// merely because text changed beneath it.
fn keep_mouse_cursor_visible(cx: &mut App) {
    cx.set_cursor_hide_mode(CursorHideMode::Never);
}

/// The app: a Chromium helper, a capture, or the window. The binary has
/// already dispatched the commands that never start one.
pub fn launch() {
    // `headless` turns on the crates' test hooks, so a headless build and
    // the Cockpit's tests compile each crate once. Under them the motion
    // kit rests unless asked to move; a headless window and every capture
    // move as the window on screen does.
    #[cfg(feature = "headless")]
    ferrite_ui::motion::testing::drive();
    // A Chromium helper process is this same binary, started
    // by Chromium with `--type=…`; it runs the helper and exits here, before
    // any shell, store or window. In the app this only readies Chromium
    // (ADR 0013); it starts on the first visual.
    visual::boot();
    // Chromium's headless check, run by CI where it ships (`visual::smoke`).
    #[cfg(feature = "cef")]
    if std::env::args().nth(1).as_deref() == Some("--visual-smoke") {
        std::process::exit(visual::smoke::run());
    }
    // The frame every window of this process wears, captures included.
    frame::install(ferrite_frame::Frame {
        menus: menus::app_menus,
    });
    // A panic must not take accepted history with it: whatever a writer
    // holds goes into its log before the process unwinds (ADR 0009).
    ferrite_engine::store::install_panic_rescue();
    // Before the first glyph is rasterised (gpui caches the answer once):
    // the product draws text as macOS does; only the parity captures turn
    // smoothing off to match the browser-drawn prototype pixel for pixel.
    if std::env::args().nth(1).as_deref() == Some("--visual-reference") {
        platform_text::disable_font_smoothing();
    } else {
        platform_text::follow_system_font_smoothing();
    }
    #[cfg(feature = "visual-reference")]
    if std::env::args().nth(1).as_deref() == Some("--visual-reference") {
        cockpit::visual_reference::capture(
            std::env::args()
                .nth(2)
                .expect("an output directory is required"),
        );
        return;
    }
    // The loops overlay's pixel parity: one scene drawn with and without
    // it at the same instants (`visual_reference::loops_parity`).
    #[cfg(feature = "visual-reference")]
    if std::env::args().nth(1).as_deref() == Some("--loops-parity") {
        cockpit::visual_reference::loops_parity(
            std::env::args()
                .nth(2)
                .expect("an output directory is required"),
        );
        return;
    }
    // The working mark's preview frames (`visual_reference::working_orbs`).
    #[cfg(feature = "visual-reference")]
    if std::env::args().nth(1).as_deref() == Some("--working-orbs") {
        cockpit::visual_reference::working_orbs(
            std::env::args()
                .nth(2)
                .expect("an output directory is required"),
        );
        return;
    }
    // The motion preview's frames (`visual_reference::motion_preview`).
    #[cfg(feature = "visual-reference")]
    if std::env::args().nth(1).as_deref() == Some("--motion-preview") {
        cockpit::visual_reference::motion_preview(
            std::env::args()
                .nth(2)
                .expect("an output directory is required"),
        );
        return;
    }
    // Visuals' agent screenshots (`visual::shots::snapshots`).
    #[cfg(feature = "visual-reference")]
    if std::env::args().nth(1).as_deref() == Some("--visual-snapshots") {
        visual::shots::snapshots(
            std::env::args()
                .nth(2)
                .expect("an output directory is required"),
        );
        return;
    }
    // The same capture over the real provider CLIs, on a throwaway repo
    // and store (`visual_reference::live`).
    #[cfg(feature = "visual-reference")]
    if std::env::args().nth(1).as_deref() == Some("--live-reference") {
        cockpit::visual_reference::live_capture(
            std::env::args()
                .nth(2)
                .expect("an output directory is required"),
        );
        return;
    }
    // The window drawn off-screen and driven through the Server's API
    // (`ferrite_cockpit::headless`, ADR 0038).
    #[cfg(feature = "headless")]
    if std::env::args().nth(1).as_deref() == Some("--headless") {
        ferrite_cockpit::headless::run(http_client(), ferrite_engine::providers::plugin_installs());
        return;
    }
    // The operator's settings live beside the store (`~/.ferrite`), and
    // the log and crash reports beside them: opened first, so everything
    // after is on record.
    let settings_dir = settings_dir();
    ferrite_core::diagnostics::open(&settings_dir);
    let args: Vec<String> = std::env::args().collect();
    let browser_smoke = cfg!(feature = "browser-smoke")
        && args.iter().any(|arg| arg == "--browser-window-smoke");
    if browser_smoke {
        ferrite_core::log!("browser window smoke: launch pid {}", std::process::id());
    }
    let demo = demo::Demo::from_args(&args);
    // One Ferrite updates itself: the first window, which holds the update
    // claim for as long as it runs (ADR 0023, 0025). A Ferrite update the
    // last run downloaded installs now, before this window starts a Server
    // from the old executable. A successful install does not return here:
    // the new Ferrite takes this process's place.
    let ferrite_updates =
        ferrite_update::enabled() && demo.is_none() && ferrite_update::claim(&settings_dir);
    let whats_new = ferrite_updates
        .then(|| ferrite_update::at_launch(&settings_dir))
        .flatten();
    // Before the args, the store, or any spawn: a Dock launch has no PATH
    // worth the name until the login shell is asked (crate::shell).
    let dock = ferrite_core::login_shell::adopt_login_environment();
    let (settings, unreadable) = match Settings::load(&settings_dir) {
        Ok(settings) => (settings, None),
        Err(e) => {
            ferrite_core::log!("settings.json could not be read: {e}");
            (Settings::default(), Some(e.to_string()))
        }
    };
    let provider = match flag(&args, "--provider") {
        None => settings.default_provider,
        Some("claude") => Provider::Claude,
        Some("codex") => Provider::Codex,
        Some("grok") => Provider::Grok,
        Some("gemini") => Provider::Gemini,
        Some(other) => {
            eprintln!("ferrite: unknown provider `{other}` (claude, codex, grok, gemini)");
            std::process::exit(2);
        }
    };
    // Every --import <path>: a session file from the Claude or Codex CLI,
    // adopted as a Thread of its own.
    let mut imports: Vec<String> = Vec::new();
    for (at, arg) in args.iter().enumerate() {
        if arg != "--import" {
            continue;
        }
        match args.get(at + 1) {
            Some(path) => imports.push(path.clone()),
            // Silently dropping it would look like an import that did nothing.
            None => {
                eprintln!("ferrite: --import needs the path of a session file");
                std::process::exit(2);
            }
        }
    }
    // `--remote <ssh target>`: start on that machine (ADR 0026).
    let remote = flag(&args, "--remote").map(str::to_string);
    if let Some(Err(e)) = remote.as_deref().map(ferrite_core::machine::check_target) {
        eprintln!("ferrite: --remote: {e}");
        std::process::exit(2);
    }
    // The icons are registered on the application, before `run`:
    // `with_assets` replaces both the asset source and the SVG renderer,
    // and `svg()` finds neither afterwards.
    kit::application()
        .with_assets(icons::Assets)
        .with_http_client(http_client())
        .run(move |cx: &mut App| {
            if browser_smoke {
                ferrite_core::log!("browser window smoke: native application callback");
            }
            keep_mouse_cursor_visible(cx);
            ferrite_pane::pane::init_components(cx);
            motion::init(cx);
            register_fonts(cx);
            visual::init(cx);
            visual::engine::shutdown_on_quit(cx);
            visual::diagram::init(settings.visuals != ferrite_core::visual::Level::Off, cx);

            // A refused key is said by the window (`cockpit::user_commands`).
            let (keys, keys_refused) = keymap::with_user_keys(keymap::PLATFORM, &settings.keys);
            frame::active().bind_keys(keys, cx);

            let defaults = std::sync::Arc::new(std::sync::Mutex::new(
                SessionDefaults::from_settings(&settings),
            ));
            // The demo runs its scripted Sessions in this process. Every
            // other launch is a window on the Server, which spawns the real
            // provider CLIs and keeps them when it goes (ADR 0025).
            let (mut core, machines) = if let Some(demo) = &demo {
                (demo.cockpit(store_dir()), None)
            } else {
                // A released app's Server is launchd's (the Run key's) from
                // its first launch, so the agents' Threads resume at login;
                // a development build starts its own. Each launch rewrites
                // the LaunchAgent when the app moved.
                if settings.start_at_login && !ferrite_cockpit::DEV {
                    if let Err(e) = std::env::current_exe()
                        .and_then(|exe| ferrite_core::server::agent::start_at_login(&exe, true))
                    {
                        ferrite_core::log!("the server will not start at login: {e}");
                    }
                }
                // The Server's agents' `show_visual` calls are drawn by the
                // app's off-screen browser (ADR 0013).
                let renderer: std::sync::Arc<dyn ferrite_core::visual::Renderer> =
                    std::sync::Arc::new(visual::renderer::start(cx));
                // This computer's Server, `--remote`'s machine and every
                // enabled saved one, held at once (ADR 0026).
                let mut machines = machines::Machines::new(
                    machines::Reach {
                        settings_dir: settings_dir.clone(),
                        store: store_dir(),
                        executable: std::env::current_exe().unwrap_or_default(),
                        client: ferrite_core::protocol::Peer {
                            name: "ferrite".into(),
                            version: env!("CARGO_PKG_VERSION").into(),
                        },
                        renderer: Some(renderer),
                        browser: cfg!(feature = "cef"),
                        driven: false,
                        bridge: ferrite_core::machine::Bridge::for_machine,
                    },
                    &settings.machines,
                    remote.as_deref(),
                    settings.local_environment_enabled,
                );
                let core = machines.cockpit();
                (core, Some(machines))
            };
            let (adopted, refused) = adopt(&mut core, &imports);
            for refusal in refused {
                ferrite_core::log!("{refusal}");
            }
            // A Dock launch has no directory of its own either: launchd starts
            // it in `/`, which is no Project. It stands where the newest Thread
            // works instead, so the launch project and every draft begin there.
            if dock {
                if let Err(e) = std::env::set_current_dir(dock_launch_dir(&core)) {
                    ferrite_core::log!("cannot stand in the launch directory: {e}");
                }
            }
            for thread in adopted {
                if let Err(e) = core.revive_and_wait(thread) {
                    ferrite_core::log!("imported thread {} would not open: {e}", thread.thread());
                }
            }
            // The Server restores the Threads that were open; an empty
            // store starts as a draft Pane (#29).
            if let Some(demo) = &demo {
                demo.seed(&mut core, provider);
            }
            let demo = demo.is_some();

            // Who posts the system notifications (ADR 0017): the bundle's
            // identifier, and on Windows the AppUserModelID.
            if browser_smoke {
                ferrite_core::log!("browser window smoke: setting native app identity");
            }
            cx.set_app_identity("com.github.josephwylie.ferrite", "Ferrite");
            if browser_smoke {
                ferrite_core::log!("browser window smoke: opening native window; Threads {:?}", core.threads());
            }
            let opening = if demo {
                WindowBounds::Windowed(Bounds::centered(None, size(px(1440.), px(900.)), cx))
            } else {
                saved_window_bounds(&settings_dir, cx)
            };
            if browser_smoke {
                ferrite_core::log!("browser window smoke: native bounds computed");
            }
            let mut cockpit_window = None;
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(opening),
                        // The titlebar blends into the app: on macOS the
                        // traffic lights sit in the nav's top chrome (#22
                        // D24). Windows has no
                        // lights to keep, so hiding its titlebar hides the
                        // caption buttons too — the frame draws them back
                        // into the same band, which is the whole point: one
                        // band, not the system's bar above the app's.
                        titlebar: Some(TitlebarOptions {
                            title: Some("ferrite".into()),
                            appears_transparent: cfg!(target_os = "macos") || frame::CUSTOM,
                            traffic_light_position: Some(point(
                                px(theme::TRAFFIC_X),
                                px(theme::TRAFFIC_Y),
                            )),
                        }),
                        // Only the empty top strip moves the window;
                        // Pane heads and transcript text below it keep
                        // their own drag gestures (the frame's titlebar).
                        app_owns_titlebar_drag: cfg!(target_os = "macos"),
                        // Below this the title, the add control and the
                        // caption group collide, and no Pane reaches L2.
                        window_min_size: Some(size(
                            px(theme::WINDOW_MIN_W),
                            px(theme::WINDOW_MIN_H),
                        )),
                        // Opaque on every platform.
                        window_background: gpui::WindowBackgroundAppearance::Opaque,
                        // Windows draws a DirectComposition window with no
                        // redirection bitmap: shown before gpui presents,
                        // it is an empty see-through frame. It opens hidden
                        // and is shown with its first frame (below).
                        show: !cfg!(target_os = "windows"),
                        ..Default::default()
                    },
                    |window, cx| {
                        motion::adopt_renderer(window.gpu_specs(), cx);
                        let view = cx.new(|cx| {
                            CockpitView::new_with_machines(
                                core,
                                provider,
                                cockpit::Preferences {
                                    settings: settings.clone(),
                                    dir: settings_dir.clone(),
                                    defaults: defaults.clone(),
                                    cli_updates: !browser_smoke,
                                    ferrite_updates,
                                    whats_new: whats_new.clone(),
                                    unreadable: unreadable.clone(),
                                    keys_refused: keys_refused.clone(),
                                    setup_home: (!browser_smoke).then(|| {
                                        ferrite_core::setup_sync::Home::from_env()
                                            .map(|home| {
                                                home.with_installs(
                                                    ferrite_engine::providers::plugin_installs(),
                                                )
                                            })
                                            .map_err(|error| error.to_string())
                                    }),
                                },
                                machines,
                                cx,
                            )
                        });
                        // The kit Root paints the window's ground
                        // (`GROUND`) under every region.
                        #[cfg(feature = "browser-smoke")]
                        let smoke = std::env::args().any(|arg| arg == "--browser-window-smoke");
                        #[cfg(not(feature = "browser-smoke"))]
                        let smoke = false;
                        #[cfg(feature = "browser-smoke")]
                        if smoke {
                            CockpitView::start_browser_smoke(view.clone(), window, cx);
                        }
                        // The launch screen on every start but a smoke run's.
                        let content = cx.new(|cx| {
                            if smoke {
                                cockpit_window::CockpitWindow::new(view, window, cx)
                            } else {
                                cockpit_window::CockpitWindow::launching(view, window, cx)
                            }
                        });
                        // The Cockpit the window shows when it is asked:
                        // it is built afresh on another machine.
                        let closing = content.downgrade();
                        window.on_window_should_close(cx, move |window, cx| {
                            closing
                                .update(cx, |content, _| content.cockpit().clone())
                                .map(|view| {
                                    view.update(cx, |view, cx| view.close_requested(window, cx))
                                })
                                .unwrap_or(true)
                        });
                        cockpit_window = Some(content.downgrade());
                        cx.new(|cx| {
                            if !demo {
                                remember_window_bounds(settings_dir.clone(), window, cx);
                            }
                            kit::component::Root::new(content, window, cx)
                                .bordered(false)
                                .bg(rgb(theme::GROUND))
                        })
                    },
                )
                .unwrap_or_else(|error| {
                    ferrite_core::log!("cannot open Ferrite's native window: {error}");
                    panic!("cannot open Ferrite's native window: {error}");
                });
            // ⌘Q asks first while an agent works or a Decision waits — in
            // this process; a Server's agents keep running.
            let cockpit_window: WeakEntity<cockpit_window::CockpitWindow> =
                cockpit_window.expect("the window built its Cockpit");
            cx.on_action(move |_: &Quit, cx| {
                let asked = window.update(cx, |_, window, cx| {
                    cockpit_window
                        .update(cx, |content, _| content.cockpit().clone())
                        .map(|view| view.update(cx, |view, cx| view.request_quit(window, cx)))
                });
                if !matches!(asked, Ok(Ok(()))) {
                    cx.quit();
                }
            });
            // The app's and the window's own verbs (the Ferrite and Window
            // menus): the platform does each.
            cx.on_action(|_: &Hide, cx| cx.hide());
            cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
            cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
            cx.on_action(move |_: &Minimize, cx| {
                window
                    .update(cx, |_, window, _| window.minimize_window())
                    .ok();
            });
            cx.on_action(move |_: &Zoom, cx| {
                window.update(cx, |_, window, _| window.zoom_window()).ok();
            });

            window
                .update(cx, |_, window, cx| {
                    // A hidden window is sent no frames: `open_window` has
                    // drawn the first one, and showing it presents it.
                    if cfg!(target_os = "windows") {
                        window.activate_window();
                    }
                    cx.activate(true)
                })
                .unwrap();
        });
}

/// Adopt CLI sessions started outside Ferrite, on this computer, whose
/// files they are. Each Thread is durable the moment import returns, so it
/// opens like any parked one. A refusal is the operator's to read: the file
/// is named and the provider's own words are shown, and the run carries on
/// without it.
fn adopt(cockpit: &mut Cockpit, paths: &[String]) -> (Vec<ThreadKey>, Vec<String>) {
    let mut adopted = Vec::new();
    let mut refused = Vec::new();
    let Some(here) = cockpit.this_computer() else {
        let refused = paths
            .iter()
            .map(|path| format!("cannot import {path}: this computer is turned off"))
            .collect();
        return (adopted, refused);
    };
    for path in paths {
        match cockpit.import(here, std::path::Path::new(path)) {
            Ok(thread) => adopted.push(thread),
            // Reported, not printed: the caller decides where an operator
            // reads it, and a test can read it too.
            Err(e) => refused.push(format!("cannot import {path}: {e}")),
        }
    }
    (adopted, refused)
}

/// Where a Dock launch stands, in place of the `/` launchd starts it in:
/// the directory the newest Thread works in — its Project's root, else its
/// binding's repo — skipping Threads whose directory is gone; with no
/// Thread, the newest registered Project still on disk; with none, home,
/// where a new terminal opens.
fn dock_launch_dir(cockpit: &Cockpit) -> std::path::PathBuf {
    // Only this computer's directories are here to stand in.
    let Some(here) = cockpit.this_computer() else {
        return home_dir().unwrap_or_else(|| "/".into());
    };
    let parked = cockpit.parked().unwrap_or_default();
    let worked = parked
        .iter()
        .rev()
        .filter(|thread| thread.machine() == here)
        .filter_map(|thread| cockpit.peek(*thread).ok())
        .filter_map(|meta| {
            meta.project_id
                .and_then(|id| cockpit.registry(here).reading().project(id))
                .map(|project| project.root.clone())
                .or_else(|| {
                    meta.workspace.map(|binding| match binding {
                        WorkspaceBinding::Main { checkout } => checkout,
                        WorkspaceBinding::Worktree { repo, .. } => repo,
                    })
                })
        })
        .find(|dir| dir.is_dir());
    let registered = || {
        cockpit
            .registry(here)
            .projects()
            .iter()
            .rev()
            .map(|project| project.root.clone())
            .find(|root| root.is_dir())
    };
    worked
        .or_else(registered)
        .or_else(home_dir)
        .unwrap_or_else(|| std::path::PathBuf::from("/"))
}

fn home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let at = args.iter().position(|arg| arg == name)?;
    args.get(at + 1).map(String::as_str)
}

/// The first of the demo's flags `args` names (`demo`).
fn demo_flag(args: &[String]) -> Option<&str> {
    args.iter()
        .map(String::as_str)
        .find(|arg| ["--demo", "--load", "--panes"].contains(arg))
}

#[cfg(test)]
mod tests {
    // No `use super::*`: the crate root globs `gpui::*`, whose `test` macro
    // would capture the `#[test]` this macro expands to and recurse.
    use super::{adopt, demo_flag, dock_launch_dir, keep_mouse_cursor_visible};
    use ferrite_client::cockpit::Cockpit;
    use ferrite_cockpit::demo;
    use ferrite_core::checkout::WorkspaceChoice;
    use ferrite_core::provider::Provider;
    use ferrite_engine::store::Store;

    #[gpui::test]
    fn typing_does_not_hide_the_mouse_cursor(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            keep_mouse_cursor_visible(cx);
            assert_eq!(cx.cursor_hide_mode(), gpui::CursorHideMode::Never);
        });
    }

    /// A Dock launch stands where the newest Thread works — launchd's `/`
    /// is no Project — else in the newest registered Project, else at home.
    #[test]
    fn a_dock_launch_stands_where_the_newest_thread_works() {
        let dir = std::env::temp_dir().join(format!("ferrite-launch-{}-dock", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = super::home_dir().expect("a home directory is set");
        let store = Store::open(dir.clone()).unwrap();
        let mut core = Cockpit::new(store, Box::new(demo::Spawn::new(false)));
        assert_eq!(dock_launch_dir(&core), home, "an empty store: home");

        let checkout =
            ferrite_core::git_read::canonical(&std::env::current_dir().unwrap());
        let here = core.this_computer().unwrap();
        core.register_project(here, &checkout).now().unwrap();
        assert_eq!(
            dock_launch_dir(&core),
            checkout,
            "a registered Project, no Thread yet: the Project"
        );
        core.open(
            here,
            Provider::Claude,
            WorkspaceChoice::Main {
                checkout: checkout.clone(),
            },
        )
        .unwrap();
        // A newer Thread in a directory that is gone by the next launch.
        let gone = dir.join("gone");
        std::fs::create_dir_all(&gone).unwrap();
        core.open(
            here,
            Provider::Claude,
            WorkspaceChoice::Main {
                checkout: gone.clone(),
            },
        )
        .unwrap();
        drop(core);
        std::fs::remove_dir_all(&gone).unwrap();
        // The next launch: every Thread parked, the newest whose directory
        // still exists the one that answers.
        let core = Cockpit::new(Store::open(dir).unwrap(), Box::new(demo::Spawn::new(false)));
        assert_eq!(dock_launch_dir(&core), checkout);
    }

    /// Leg 3: a file that is not a session file is refused in the operator's
    /// words, and the cockpit carries on without it.
    #[test]
    fn an_unimportable_file_is_refused_and_adopted_by_nobody() {
        let dir = std::env::temp_dir().join(format!(
            "ferrite-launch-{}-import-refusal",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bogus = dir.join("not-a-session.jsonl");
        std::fs::write(&bogus, "this is not a session file\n").unwrap();
        let store = Store::open(dir.join("threads")).unwrap();
        let mut core = Cockpit::new(store.clone(), Box::new(demo::Spawn::new(false)));

        let (adopted, refused) = adopt(&mut core, &[bogus.to_string_lossy().to_string()]);

        assert!(adopted.is_empty());
        // The operator is told what was refused and why, in the provider's
        // own words — not left with a launch that quietly did nothing.
        assert_eq!(refused.len(), 1);
        assert!(
            refused[0].contains("not-a-session.jsonl") && refused[0].contains("not an importable"),
            "unhelpful refusal: {}",
            refused[0]
        );
        // Nothing half-made was left in the store either.
        assert!(store.thread_ids().unwrap().is_empty());
    }

    /// The demo's flags are the demo's, wherever they stand, and nothing
    /// else is.
    #[test]
    fn the_demos_flags_are_its_own() {
        let args = |words: &[&str]| -> Vec<String> {
            std::iter::once("ferrite").chain(words.iter().copied()).map(String::from).collect()
        };
        for (words, flag) in [
            (&["--demo"][..], "--demo"),
            (&["--demo", "parity"][..], "--demo"),
            (&["--provider", "codex", "--load"][..], "--load"),
            (&["--panes", "24", "--load"][..], "--panes"),
        ] {
            assert_eq!(demo_flag(&args(words)), Some(flag), "{words:?}");
        }
        for words in [&[][..], &["--provider", "codex"][..], &["--import", "a.jsonl"][..]] {
            assert_eq!(demo_flag(&args(words)), None, "{words:?}");
        }
    }

    /// A build without the demo refuses its flags in so many words, naming
    /// the build that has it.
    #[cfg(not(feature = "demo"))]
    #[test]
    fn a_build_without_the_demo_says_so() {
        assert_eq!(
            super::demo::refusal("--load"),
            "--load is the demo's, and this build has no demo: run `cargo run -p ferrite --features demo -- --load`"
        );
    }

    /// Rule 10 over the app's render code (`ferrite_ui::face`).
    #[test]
    fn render_code_draws_only_covered_glyphs() {
        ferrite_ui::face::assert_render_code_draws_only_covered_glyphs(&[
            ("lib.rs", include_str!("lib.rs")),
            ("menus.rs", include_str!("menus.rs")),
        ]);
    }
}

fn frame_of(bounds: Bounds<Pixels>) -> window_frame::Frame {
    window_frame::Frame {
        x: bounds.origin.x.into(),
        y: bounds.origin.y.into(),
        width: bounds.size.width.into(),
        height: bounds.size.height.into(),
    }
}

/// Where the window opens: where it was left, on a display that is still
/// there (`WindowFrame::fitted`), else centred as a first launch is.
fn saved_window_bounds(dir: &std::path::Path, cx: &App) -> WindowBounds {
    let displays: Vec<window_frame::Frame> = cx
        .primary_display()
        .into_iter()
        .chain(cx.displays())
        .map(|display| frame_of(display.visible_bounds()))
        .collect();
    let fitted = window_frame::WindowFrame::load(dir)
        .and_then(|saved| saved.fitted(&displays, (theme::WINDOW_MIN_W, theme::WINDOW_MIN_H)));
    let Some(fitted) = fitted else {
        return WindowBounds::Windowed(Bounds::centered(None, size(px(1440.), px(900.)), cx));
    };
    let frame = fitted.frame;
    let bounds = Bounds::new(
        point(px(frame.x), px(frame.y)),
        size(px(frame.width), px(frame.height)),
    );
    if fitted.maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

/// Keep the window's frame on disk as it moves, once it has been still.
fn remember_window_bounds<T: 'static>(
    dir: std::path::PathBuf,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    let latest = std::rc::Rc::new(std::cell::Cell::new(0u64));
    cx.observe_window_bounds(window, move |_, window, cx| {
        let (bounds, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(bounds) => (bounds, false),
            WindowBounds::Maximized(bounds) => (bounds, true),
            WindowBounds::Fullscreen(bounds) => (bounds, false),
        };
        let frame = window_frame::WindowFrame { frame: frame_of(bounds), maximized };
        let moved = latest.get() + 1;
        latest.set(moved);
        let (latest, dir) = (latest.clone(), dir.clone());
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            if latest.get() == moved {
                if let Err(error) = frame.save(&dir) {
                    ferrite_core::log!("window frame not saved: {error}");
                }
            }
        })
        .detach();
    })
    .detach();
}

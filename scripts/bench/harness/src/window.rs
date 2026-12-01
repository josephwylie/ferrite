//! The production Cockpit window, drawn off-screen (`ferrite --headless`'s
//! own app: real text shaping, the Cockpit's components and fonts), on a
//! client attached over a real socket to a Server running the production
//! pump on its own thread (`ferrite_server::fixture_machine`), whose
//! Sessions the bench feeds. The window is never shown.
//!
//! What differs from the shipped app, and so from what is timed here: the
//! window's executor is gpui's test scheduler, so the window's background
//! tasks run on its own thread inside `step`; a test-support build records
//! each frame's debug bounds and text; nothing is presented to a GPU; and
//! the agent is fed `SessionEvent`s, skipping a provider's JSON parse.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ferrite_client::cockpit::{Attach, Cockpit, Endpoint, ServerState};
use ferrite_core::protocol::Peer;
use ferrite_core::provider::Provider;
use ferrite_core::{MachineKey, SessionEvent, ThreadId};
use gpui::{
    AnyWindowHandle, AppContext as _, HeadlessAppContext, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, Styled as _,
};

use crate::fixture::{Feeds, Scripted};

/// A Server on `store` in this process, and a client attached to it as
/// this computer's: the Cockpit the window will draw.
pub struct Served {
    pub core: Cockpit,
    pub feeds: Feeds,
}

impl Served {
    pub fn start(store: &Path) -> Self {
        let feeds = serve(store);
        let core = attach(store);
        Self { core, feeds }
    }

    /// Send `event` down `thread`'s Session, as its agent would.
    pub fn feed(feeds: &Feeds, thread: ThreadId, event: SessionEvent) {
        let feeds = feeds.lock().unwrap();
        let session = feeds.get(&thread).expect("the Thread's Session is running");
        session.send(event).expect("the Session's channel is open");
    }

    /// Wait until `thread`'s Session has started on the Server.
    pub fn await_session(&mut self, thread: ThreadId) {
        let feeds = self.feeds.clone();
        ferrite_core::doorbell::until("the Thread's Session never started", || {
            self.core.pump();
            feeds.lock().unwrap().contains_key(&thread)
        });
    }
}

/// A Server on `store`, on a thread of this process: the production
/// Server's pump, its Sessions the bench's to feed.
pub fn serve(store: &Path) -> Feeds {
    let feeds = Feeds::default();
    let _dial = ferrite_server::fixture_machine(store.to_path_buf(), Box::new(Scripted::fed(feeds.clone())))
        .expect("start the Server");
    feeds
}

/// A client attached to the Server on `store` as this computer's, as a
/// window's is, once the Server has welcomed it.
pub fn attach(store: &Path) -> Cockpit {
    let mut core = Cockpit::attach(Attach {
        store: store.to_path_buf(),
        // The Server above already answers at the Store's address: a
        // window that found none would start this, and fail.
        server: Endpoint::Local {
            executable: PathBuf::from("ferrite-bench-starts-no-server"),
        },
        saved_as: MachineKey(None),
        client: Peer {
            name: "ferrite-bench".into(),
            version: "0".into(),
        },
        renderer: None,
        browser: false,
        driven: false,
    });
    ferrite_core::doorbell::until("the Server never welcomed the client", || {
        core.pump();
        matches!(core.server(core.first_machine()), Some(ServerState::Attached { .. }))
    });
    core
}

/// The off-screen window and the clock it runs on.
pub struct Window {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    synced: Instant,
}

/// One step's cost on the window's thread: its tasks (the pump and what
/// it syncs, and any draw their updates flushed), and its frame (the
/// frame callbacks and the draw they asked for).
#[derive(Clone, Copy, Default)]
pub struct Step {
    pub tasks: Duration,
    pub frame: Duration,
}

impl Step {
    pub fn busy(&self) -> Duration {
        self.tasks + self.frame
    }
}

impl Window {
    /// The production window around `core`, as `ferrite --headless` opens
    /// it, at the app's size.
    pub fn open(core: Cockpit) -> Self {
        // The app's frame around the Cockpit, installed as the app does.
        ferrite_ui::frame::install(ferrite_frame::Frame { menus: Vec::new });
        let keys = ferrite_ui::keymap::with_user_keys(ferrite_ui::keymap::PLATFORM, &Default::default()).0;
        let mut cx = ferrite_cockpit::headless::app(keys);
        let window = cx
            .open_window(gpui::size(gpui::px(1440.), gpui::px(900.)), |window, cx| {
                let cockpit = cx.new(|cx| {
                    ferrite_cockpit::cockpit::CockpitView::new_with_provider(core, Provider::Claude, cx)
                });
                let content = cx.new(|cx| {
                    ferrite_cockpit::cockpit_window::CockpitWindow::new(cockpit, window, cx)
                });
                cx.new(|cx| {
                    gpui::component::Root::new(content, window, cx)
                        .bordered(false)
                        .bg(ferrite_ui::theme::paint::WINDOW)
                })
            })
            .expect("open the off-screen window");
        let mut this = Self {
            cx,
            window: window.into(),
            synced: Instant::now(),
        };
        this.draw();
        this
    }

    /// One turn of the window's loop: its clock caught up with real time,
    /// every task due run as it passes (the Cockpit's pump among them, which applies
    /// what the Server sent and syncs the Panes), the next frame's
    /// callbacks run, and the window drawn where something changed. A
    /// test-support app draws a dirty window as the update that dirtied it
    /// flushes; the last, empty update draws what the frame callbacks did.
    pub fn step(&mut self) -> Step {
        let started = Instant::now();
        // The test scheduler runs each task as the clock passes its timer:
        // the pump runs here, so the catching up is timed.
        self.cx.advance_clock(started - self.synced);
        self.synced = started;
        self.cx.run_until_parked();
        let ran = Instant::now();
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.simulate_next_frame(cx);
            })
            .expect("the off-screen window stands");
        self.cx.update(|_| {});
        Step {
            tasks: ran - started,
            frame: ran.elapsed(),
        }
    }

    /// Steps for `span` of real time, a millisecond apart.
    pub fn run_for(&mut self, span: Duration) {
        let until = Instant::now() + span;
        while Instant::now() < until {
            self.step();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A frame drawn whatever changed.
    pub fn draw(&mut self) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.draw(cx).clear(cx);
            })
            .expect("the off-screen window stands");
    }

    /// With `BENCH_SHOTS` set to a folder, a picture of the window there
    /// as `name.png`: what a run drew, for whoever doubts it.
    pub fn shot(&mut self, name: &str) {
        let Some(dir) = std::env::var_os("BENCH_SHOTS").map(PathBuf::from) else {
            return;
        };
        self.draw();
        let image = self.cx.capture_screenshot(self.window).expect("capture the window");
        let _ = std::fs::create_dir_all(&dir);
        image.save(dir.join(format!("{name}.png"))).expect("save the picture");
    }

    /// The text lines the last frame drew inside the last element painted
    /// with `selector`.
    pub fn text(&mut self, selector: &str) -> Vec<String> {
        self.cx
            .update_window(self.window, |_, window, _| window.debug_text(selector))
            .ok()
            .flatten()
            .map(|lines| lines.into_iter().map(String::from).collect())
            .unwrap_or_default()
    }

    /// Whether the newest answer the last frame drew holds `words`.
    pub fn answer_shows(&mut self, words: &str) -> bool {
        self.text("transcript-answer")
            .iter()
            .any(|line| line.contains(words))
    }

    /// A press at the centre of what `selector` drew, the pointer moved
    /// there first, as the operator's hand does. False when nothing drew
    /// it.
    pub fn click(&mut self, selector: &str) -> bool {
        let Some(bounds) = self
            .cx
            .update_window(self.window, |_, window, _| window.debug_bounds(selector))
            .ok()
            .flatten()
        else {
            return false;
        };
        let at = bounds.center();
        let modifiers = Modifiers::default();
        for event in [
            PlatformInput::MouseMove(MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers,
            }),
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers,
                click_count: 1,
            }),
        ] {
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.dispatch_event(event, cx);
                })
                .expect("the off-screen window stands");
        }
        true
    }
}

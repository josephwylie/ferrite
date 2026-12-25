use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ferrite_client::cockpit::{Attach, Cockpit, Endpoint, ServerState};
use ferrite_core::protocol::Peer;
use ferrite_core::provider::Provider;
use ferrite_core::{MachineKey, SessionEvent, ThreadId};
use ferrite_engine::store::Store;
use gpui::{
    AnyWindowHandle, AppContext as _, Bounds, HeadlessAppContext, KeyUpEvent, Keystroke, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput,
    ScrollDelta, ScrollWheelEvent, Styled as _,
};

use crate::fixture::{Feeds, Scripted};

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

    pub fn feed(feeds: &Feeds, thread: ThreadId, event: SessionEvent) {
        let feeds = feeds.lock().unwrap();
        let session = feeds.get(&thread).expect("the Thread's Session is running");
        session.send(event).expect("the Session's channel is open");
    }

    pub fn await_session(&mut self, thread: ThreadId) {
        let feeds = self.feeds.clone();
        ferrite_core::doorbell::until("the Thread's Session never started", || {
            self.core.pump();
            feeds.lock().unwrap().contains_key(&thread)
        });
    }
}

pub fn serve(store: &Path) -> Feeds {
    let feeds = Feeds::default();
    let _dial = ferrite_server::fixture_machine(store.to_path_buf(), Box::new(Scripted::fed(feeds.clone())))
        .expect("start the Server");
    feeds
}

/// The Server `serve` starts, alone in a process of its own, so its memory is
/// its own too. It ends when this is dropped or this process ends.
pub struct ServerProcess(Child);

impl ServerProcess {
    pub fn start(store: &Path) -> Self {
        let child = Command::new(std::env::current_exe().expect("the bench's own path"))
            .arg("serve")
            .arg(store)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .expect("start the Server's process");
        Self(child)
    }

    /// The process body: serve `store` until the process that started it goes.
    /// Told anything, it makes the indexes its logs lack.
    pub fn run(store: &Path) {
        let _feeds = serve(store);
        for _ in std::io::stdin().bytes().map_while(Result::ok) {
            drop(Store::open(store).expect("open the Store").index_logs());
        }
    }

    pub fn index_logs(&mut self) {
        let told = self.0.stdin.as_mut().expect("it was started with one");
        told.write_all(b"i").expect("tell the Server's process");
    }

    pub fn id(&self) -> u32 {
        self.0.id()
    }

    pub fn working_set_mb(&self, counter: &str) -> f64 {
        working_set_mb(self.0.id(), counter)
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `counter` is a property of PowerShell's `Get-Process`; elsewhere than on
/// Windows this is NaN.
pub fn working_set_mb(process: u32, counter: &str) -> f64 {
    let bytes = Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("(Get-Process -Id {process}).{counter}")])
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok()?.trim().parse::<f64>().ok());
    bytes.map_or(f64::NAN, |bytes| bytes / 1e6)
}

pub fn attach(store: &Path) -> Cockpit {
    let mut core = Cockpit::attach(Attach {
        store: store.to_path_buf(),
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

pub struct Window {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    synced: Instant,
}

#[derive(Clone, Copy)]
pub enum Pointer {
    Down,
    Drag,
    Up,
}

/// gpui's test-support build draws a dirty window when the update that
/// dirtied it flushes, so each part includes the draws it caused.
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
    /// The production window, on `core`.
    pub fn open(core: Cockpit) -> Self {
        Self::holding(|window, cx| {
            let cockpit = cx.new(|cx| {
                ferrite_cockpit::cockpit::CockpitView::new_with_provider(core, Provider::Claude, cx)
            });
            cx.new(|cx| ferrite_cockpit::cockpit_window::CockpitWindow::new(cockpit, window, cx))
                .into()
        })
    }

    /// A window that draws `content` alone.
    pub fn holding(content: impl FnOnce(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView) -> Self {
        ferrite_ui::frame::install(ferrite_frame::Frame { menus: Vec::new });
        let keys = ferrite_ui::keymap::with_user_keys(ferrite_ui::keymap::PLATFORM, &Default::default()).0;
        let mut cx = ferrite_cockpit::headless::app(keys);
        let window = cx
            .open_window(gpui::size(gpui::px(1440.), gpui::px(900.)), |window, cx| {
                let content = content(window, cx);
                cx.new(|cx| {
                    gpui::component::Root::new(content, window, cx)
                        .bordered(false)
                        .bg(gpui::rgb(ferrite_ui::theme::GROUND))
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

    pub fn update<R>(&mut self, update: impl FnOnce(&mut gpui::App) -> R) -> R {
        self.cx.update(update)
    }

    pub fn step(&mut self) -> Step {
        let started = Instant::now();
        self.cx.advance_clock(started - self.synced);
        self.synced = started;
        self.cx.run_until_parked();
        let ran = Instant::now();
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.simulate_next_frame(cx);
            })
            .expect("the off-screen window stands");
        Step {
            tasks: ran - started,
            frame: ran.elapsed(),
        }
    }

    pub fn run_for(&mut self, span: Duration) {
        let until = Instant::now() + span;
        while Instant::now() < until {
            self.step();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn draw(&mut self) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.draw(cx).clear(cx);
            })
            .expect("the off-screen window stands");
    }

    pub fn shot(&mut self, name: &str) {
        let Some(dir) = std::env::var_os("BENCH_SHOTS").map(PathBuf::from) else {
            return;
        };
        self.draw();
        let image = self.cx.capture_screenshot(self.window).expect("capture the window");
        let _ = std::fs::create_dir_all(&dir);
        image.save(dir.join(format!("{name}.png"))).expect("save the picture");
    }

    pub fn text(&mut self, selector: &str) -> Vec<String> {
        self.cx
            .update_window(self.window, |_, window, _| window.debug_text(selector))
            .ok()
            .flatten()
            .map(|lines| lines.into_iter().map(String::from).collect())
            .unwrap_or_default()
    }

    pub fn draws(&mut self) -> usize {
        self.cx
            .update_window(self.window, |_, window, _| window.debug_draws())
            .expect("the off-screen window stands")
    }

    /// `words` may break over two of the answer's lines.
    pub fn answer_shows(&mut self, words: &str) -> bool {
        self.text("transcript-answer").concat().contains(words)
    }

    /// A key going down, and the text it types when nothing binds it, as the
    /// platform delivers both. The draw it causes is inside the time returned.
    pub fn key_down(&mut self, key: &Keystroke) -> Duration {
        let pressed = Instant::now();
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.dispatch_keystroke(key.clone(), cx);
            })
            .expect("the off-screen window stands");
        pressed.elapsed()
    }

    pub fn key_up(&mut self, key: &Keystroke) -> Duration {
        let released = Instant::now();
        let keystroke = key.clone();
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
            })
            .expect("the off-screen window stands");
        released.elapsed()
    }

    pub fn press(&mut self, key: &str) {
        let key = Keystroke::parse(key).expect("a key");
        self.key_down(&key);
        self.key_up(&key);
    }

    /// Where the last frame drew `selector`.
    pub fn bounds(&mut self, selector: &str) -> Option<Bounds<Pixels>> {
        self.cx
            .update_window(self.window, |_, window, _| window.debug_bounds(selector))
            .expect("the off-screen window stands")
    }

    /// Turn the wheel over the transcript by `pixels`, up where they are more
    /// than none.
    pub fn wheel(&mut self, pixels: f32) {
        let wheel = ScrollWheelEvent {
            position: gpui::point(gpui::px(500.), gpui::px(400.)),
            delta: ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(pixels))),
            ..Default::default()
        };
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.dispatch_event(PlatformInput::ScrollWheel(wheel), cx);
            })
            .expect("the off-screen window stands");
    }

    /// Scroll the transcript, a wheel's notch at a time, until it draws
    /// `selector` clear of its edges: up while it is not drawn at all.
    pub fn scroll_to(&mut self, selector: &str) -> bool {
        self.run_for(Duration::from_millis(500));
        for _ in 0..200 {
            let seen = self.bounds(selector).map(|bounds| f32::from(bounds.center().y));
            let notch = match seen {
                Some(y) if (100. ..700.).contains(&y) => {
                    self.run_for(Duration::from_millis(500));
                    return true;
                }
                Some(y) if y >= 700. => -120.,
                _ => 120.,
            };
            self.wheel(notch);
            self.run_for(Duration::from_millis(30));
        }
        false
    }

    /// The left button going down, moving held, or let go, and the draw it
    /// causes.
    pub fn pointer(&mut self, does: Pointer, position: gpui::Point<Pixels>) -> Duration {
        let button = MouseButton::Left;
        let modifiers = Modifiers::default();
        let event = match does {
            Pointer::Down => PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            Pointer::Drag => PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(button),
                modifiers,
            }),
            Pointer::Up => PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            }),
        };
        let started = Instant::now();
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .expect("the off-screen window stands");
        started.elapsed()
    }

    pub fn click(&mut self, selector: &str) -> bool {
        let Some(bounds) = self.bounds(selector) else {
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

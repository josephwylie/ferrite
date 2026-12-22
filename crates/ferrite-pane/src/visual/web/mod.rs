// The seam is whole (wheel, keys, every cursor) though only Chromium uses all
// of it; without the engine, parts of it stand unused.
#![cfg_attr(not(feature = "cef"), allow(dead_code))]

//! Web views drawn inline: a page rendered off-screen by an engine, handed back
//! as frames for the host to draw like any other image.
//!
//! The host never positions anything on screen for the engine. It draws the
//! latest [`Frame`] wherever its own layout puts the view, so scrolling,
//! clipping and stacking need no coordination. The only things the engine is
//! told are the view's [`Viewport`] (its width and scale), the [`Input`] that
//! lands on it (in view coordinates), and whether it is visible.
//!
//! This module is GPUI-free: frames are plain BGRA pixels, and engines are
//! adapters at the [`Engine`] seam. [`fake::FakeEngine`] draws synthetic
//! frames for tests and for running without Chromium; `cef` (macOS and
//! Windows, behind the `cef` feature) is the real thing.
//!
//! Ported from `spikes/inline-cef/src/web/` (measurements and design notes in
//! that spike's NOTES-cef.md and NOTES-host.md); `View::set_html` is new.

// The second adapter: tests and captures drive it; the app runs Chromium or
// nothing.
#[cfg(feature = "cef")]
pub mod cef;
#[cfg(any(feature = "cef", test))]
mod controller;
pub mod fake;
#[cfg(all(feature = "cef", not(any(target_os = "macos", windows))))]
compile_error!("the `cef` feature (visuals) is built for macOS and Windows only");

use std::time::Duration;

use ferrite_core::browser_annotations::Viewport as CssViewport;

/// What a view shows: the agent's HTML, and the host's theme as CSS custom
/// properties (`--ferrite-*`), applied before the page's own styles.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub html: String,
    /// A `:root { --ferrite-…: … }` block. Changing it restyles the live page.
    pub theme_css: String,
}

/// The view's width in logical pixels and the display's scale factor. Height
/// is not the host's to choose: the page reports it ([`Updates::content_height`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: u32,
    pub scale: f32,
}

/// The full external browser viewport, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrowserViewport {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
}

/// Confidence that automatically discarding the document will preserve work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrowserDirty {
    Clean,
    Dirty,
    #[default]
    Unknown,
}

/// A script dialog the page is blocked on, labelled by the origin that raised
/// it so a site cannot pass its words off as the application's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogRequest {
    pub origin: String,
    pub kind: DialogKind,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt { default: String },
}

/// The operator's reply to a [`DialogRequest`]. An alert has only `Accept`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogAnswer {
    /// `confirm` returns true; `prompt` returns the text.
    Accept(String),
    /// `confirm` returns false; `prompt` returns null.
    Cancel,
}

/// What a right-click landed on, in the page's own terms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageContext {
    pub link: Option<String>,
    pub selection: Option<String>,
}

/// What a find in the page found so far. `active` counts from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub count: u32,
    pub active: u32,
}

/// A step of the page's zoom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zoom {
    In,
    Out,
    Reset,
}

impl Zoom {
    /// The sizes a browser steps through, in percent.
    const STEPS: [u16; 17] = [
        25, 33, 50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500,
    ];

    /// The size this steps to from `percent`; the ends stay.
    pub fn from(self, percent: u16) -> u16 {
        match self {
            Zoom::In => Self::STEPS.into_iter().find(|step| *step > percent),
            Zoom::Out => Self::STEPS.into_iter().rev().find(|step| *step < percent),
            Zoom::Reset => Some(100),
        }
        .unwrap_or(percent)
    }
}

/// Navigation and lifecycle state, independently readable from frame updates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserState {
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_back: bool,
    pub can_forward: bool,
    pub error: Option<String>,
    pub document_generation: u64,
    pub dirty: BrowserDirty,
    /// Only a website's own script dialog; never set for sealed visuals.
    pub dialog: Option<DialogRequest>,
    /// The last find in this document ([`Input::Find`]).
    pub found: Option<Found>,
}

/// A website tab. Its identity belongs to the conversation service; the
/// optional target identifies only the current live Chromium incarnation.
pub trait BrowserView: View {
    fn state(&self) -> BrowserState;
    /// The page's zoom in percent. Sites keep their own, as in any browser.
    fn zoom(&self) -> u16 {
        100
    }
    #[cfg(feature = "browser-smoke")]
    fn dev_tools_open(&self) -> bool {
        false
    }
    fn target_id(&self) -> Option<String>;
    fn start_annotation(&self, _generation: u64, _send_enabled: bool) -> Result<(), String> {
        Err("Live annotation requires Chromium".into())
    }
    fn take_annotation_event(&self) -> Option<super::live_annotation::Event> {
        None
    }
    fn finish_annotation(&self, _generation: u64) {}
    fn set_annotation_send_enabled(&self, _enabled: bool) {}

    fn browser_viewport(&self) -> Option<BrowserViewport> {
        None
    }
    /// The viewport as the page itself reads it: zoomed in, fewer CSS pixels
    /// of more device pixels each.
    fn css_viewport(&self) -> Option<CssViewport> {
        let viewport = self.browser_viewport()?;
        let zoom = f64::from(self.zoom()) / 100.;
        Some(CssViewport {
            width_css: f64::from(viewport.width) / zoom,
            height_css: f64::from(viewport.height) / zoom,
            device_scale: f64::from(viewport.scale) * zoom,
        })
    }
    fn resize_browser(&self, viewport: BrowserViewport);
    fn navigate(&self, url: &str) -> Result<(), String>;
    fn back(&self) -> Result<(), String>;
    fn forward(&self) -> Result<(), String>;
    fn reload(&self) -> Result<(), String>;
    fn set_protected(&self, protected: bool);
    /// Pages the site asked to open (`target=_blank`, `window.open` from a
    /// click) since the last call. The host decides where they open.
    fn take_new_windows(&self) -> Vec<String> {
        Vec::new()
    }
    /// The right-click the page reported since the last call.
    fn take_context(&self) -> Option<PageContext> {
        None
    }
    /// Reply to the pending [`BrowserState::dialog`]; a no-op without one.
    fn answer_dialog(&self, _answer: DialogAnswer) {}
    /// Stop further controller writes at dispatch while operator input owns the
    /// page. Manual `View::input` and read-only captures remain available.
    fn set_agent_paused(&self, _paused: bool) {}
    /// Advances before operator input; old native attachments remain fenced.
    fn control_epoch(&self) -> u64 {
        0
    }
    /// Release only a hidden, unprotected, confidently clean document.
    /// A released view restores its last URL lazily when shown.
    fn try_release(&self) -> Result<bool, String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub command: bool,
}

/// Input that landed on the view. Positions are logical pixels from the view's
/// top-left corner; the host converts from window coordinates.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Move {
        x: f32,
        y: f32,
        modifiers: Modifiers,
    },
    /// The pointer left the view (hover states end).
    Leave,
    Down {
        x: f32,
        y: f32,
        button: MouseButton,
        clicks: u32,
        modifiers: Modifiers,
    },
    Up {
        x: f32,
        y: f32,
        button: MouseButton,
        clicks: u32,
        modifiers: Modifiers,
    },
    /// Only forwarded when the page should scroll or zoom itself; by default the
    /// host keeps the wheel for its own scrolling.
    Wheel {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        modifiers: Modifiers,
    },
    /// A key while the view has focus. `text` is what it types, if anything.
    Key {
        key: String,
        text: Option<String>,
        down: bool,
        modifiers: Modifiers,
    },
    /// Find `text` in the page, or the next one of it when it is what the
    /// last find looked for; empty ends the find and its marks.
    Find {
        text: String,
        match_case: bool,
        forward: bool,
    },
    Zoom(Zoom),
    /// Open the page's developer tools in a window of their own, or close
    /// them.
    DevTools,
}

/// One rendered frame: tightly packed BGRA, `width * height * 4` bytes, in
/// device pixels (logical size × scale).
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Cursor {
    #[default]
    Arrow,
    Pointer,
    Text,
    Grab,
    Grabbing,
    Crosshair,
    NotAllowed,
}

/// Everything that changed since the last [`View::take`]. Each field is the
/// latest value only: frames that were superseded before the host looked are
/// dropped, never queued.
#[derive(Debug, Default, PartialEq)]
pub struct Updates {
    pub frame: Option<Frame>,
    /// The page's full content height in logical pixels (its `scrollHeight`).
    pub content_height: Option<u32>,
    pub cursor: Option<Cursor>,
}

impl Updates {
    pub fn is_empty(&self) -> bool {
        self.frame.is_none() && self.content_height.is_none() && self.cursor.is_none()
    }
}

/// Called (on the main thread) whenever a view has new [`Updates`] to take.
pub type Wake = Box<dyn Fn()>;

/// Credentials for Ferrite's private controller. Never expose these to web content.
/// The endpoint accepts a WebSocket upgrade only with this Authorization header.
#[derive(Clone)]
pub struct ControllerEndpoint {
    pub url: String,
    pub authorization: String,
}

/// A web engine. One per process, used from the main thread only.
pub trait Engine {
    /// Open a fixed-height external page, isolated from sealed inline visuals.
    /// Browser views retain live state while hidden; the conversation service
    /// must explicitly close them when safe to reclaim.
    fn open_browser(
        &self,
        _url: &str,
        _viewport: BrowserViewport,
        _wake: Wake,
    ) -> Result<Box<dyn BrowserView>, String> {
        Err("Conversation browser is unavailable in this build".into())
    }

    /// Report browser capability without starting the controller transport.
    fn browser_available(&self) -> Result<(), String> {
        Err("Conversation browser is unavailable in this build".into())
    }

    /// Start an authenticated controller transport on demand. Only external
    /// browser views are discoverable; sealed visuals never enter its registry.
    fn controller(&self) -> Result<ControllerEndpoint, String> {
        Err("Conversation browser control is unavailable in this build".into())
    }

    /// Start rendering `page` at `viewport`. `wake` is called whenever the view
    /// has updates; the first frame and content height follow shortly.
    fn open(&self, page: Page, viewport: Viewport, wake: Wake) -> Box<dyn View>;

    /// Do any work that is due on the main thread, and say how long until the
    /// engine next needs this called. The host calls it on a timer.
    fn pump(&self) -> Duration;

    /// Close all pages and stop the engine on its main thread before process
    /// exit. Idempotent; retained view handles must no longer call the engine.
    fn shutdown(&self) {}
}

/// One page. Dropping it closes the page and frees its resources; hiding it
/// for a while may free most of them too (see [`View::set_visible`]).
pub trait View {
    fn resize(&self, viewport: Viewport);
    fn input(&self, input: Input);
    /// Replace the theme without reloading the page.
    fn set_theme(&self, theme_css: &str);
    /// Replace the page's HTML: an agent still writing it, or rewriting it.
    /// The page loads again from scratch with the new document (in-page
    /// state is lost, as after a release). Reloads never pile up: HTML that
    /// arrives while one is under way waits for it, and only the newest is
    /// loaded next. Like a reload after a release, nothing is sent until the
    /// new page is laid out, so a host that keeps drawing its last frame and
    /// height shows no blank frame. A hidden view loads it when shown.
    fn set_html(&self, html: &str);
    /// Whether the host wants the view live: on screen, or close enough that
    /// it soon will be. A view starts visible.
    ///
    /// **Hidden**, it stops producing frames at once; the host keeps showing
    /// the last frame it took. A view that stays hidden for the engine's grace
    /// period (about 2 s, so scrolling past and straight back costs nothing)
    /// may be **released**: the engine frees the page and whatever runs it
    /// (for Chromium, the page's share of a renderer process). The view
    /// object stays valid and keeps everything the host gave it: the page,
    /// the latest theme and viewport, and the content height it last
    /// reported. Input sent while released is dropped.
    ///
    /// **Shown again** before the grace period ends, the live page simply
    /// repaints. Shown after a release, the page is loaded again **from
    /// scratch**: in-page state is lost (an expanded section, a zoomed-in
    /// treemap, a sort order, hover, focus, anything the page's script built
    /// up after load). Reloading takes as long as the first open (tens to a
    /// few hundred ms), during which the engine sends nothing: no blank or
    /// half-built frame and no placeholder height. Its first frame is the
    /// laid-out page, and until its page reports otherwise the view's height
    /// is the one it last reported. So a host that keeps drawing its last
    /// frame meanwhile shows no flash and no height jump.
    fn set_visible(&self, visible: bool);
    /// Everything that changed since the last call; empty if nothing did.
    fn take(&self) -> Updates;
}

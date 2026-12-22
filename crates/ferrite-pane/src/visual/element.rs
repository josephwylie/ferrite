//! The GPUI side: a web page drawn inline as an ordinary image.
//!
//! [`WebView`] is an entity you put anywhere in a GPUI tree (a list row, a
//! popover, a pane). It owns one engine [`View`] and hides everything about it:
//!
//! - **Opening and sizing.** The view opens on the first layout that knows the
//!   element's width, at that width and the window's scale factor, and is
//!   resized whenever either changes. The element is as tall as the page says
//!   its content is ([`Updates::content_height`]); until then, a placeholder.
//! - **Frames.** The engine's `wake` notifies the entity; render takes the
//!   updates and turns a new frame into a `RenderImage`, painted at the frame's
//!   own logical size from the element's top-left (so a frame that lags a
//!   resize is clipped or short, never stretched). Replaced frames are dropped
//!   from the sprite atlas on the next paint.
//! - **Input.** Mouse move, down and up over the element are forwarded in view
//!   coordinates; leaving it (or the window) sends `Leave`. The wheel is not
//!   forwarded: the surrounding list scrolls. The cursor follows the page.
//! - **Visibility.** The view is live (visible to the engine) while the
//!   element is painted *or* the host says it is near ([`WebView::set_reach`]).
//!   When a frame is drawn without the element (a virtualized list scrolled it
//!   away) and it isn't near, the view is told it is hidden; the engine may
//!   then release it after a grace period and reload it when shown again. The
//!   last frame is kept and drawn meanwhile, so a reload shows the old frame
//!   until the new one arrives: no placeholder, and the height stays the last
//!   one the page reported.
//! - **Pre-opening.** A view the host marks near is opened (or shown again)
//!   before it is ever painted, at the width the host says it will have, so by
//!   the time it scrolls in its frame and height are already there. Updates
//!   are taken as they arrive, painted or not, and a content height change is
//!   announced with [`HeightChanged`] so a list can remeasure the row while it
//!   is still off-screen.
//! - **Pointer capture.** A press inside the view keeps `Move` and `Up` going
//!   to the page until the button is released, wherever the pointer or the
//!   keyboard goes, so a drag never leaves the page thinking a button is
//!   still down. Only the window losing the operator ends it sooner.
//!
//! Ported from `spikes/inline-cef/src/element.rs` (its measurements are in
//! that spike's NOTES-host.md). [`pump`] drives the engine; start it once.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use futures::channel::mpsc;
use futures::StreamExt;
use gpui::{
    div, fill, hsla, px, relative, size, App, AppContext, Bounds, Context, Corners, CursorStyle,
    DispatchPhase, Element, ElementId, Entity, EventEmitter, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, RenderImage, Style, Window,
};

use crate::visual::web::{
    self, BrowserState, BrowserView, BrowserViewport, Cursor, Engine, Frame, Input, Page, View,
    Viewport,
};
use gpui::prelude::*;

/// The element's height before the page has reported its own.
pub const PLACEHOLDER_HEIGHT: f32 = 240.0;
/// The pump never sleeps less than this, whatever the engine asks.
const MIN_PUMP: Duration = Duration::from_millis(1);

/// A web page drawn inline. See the module docs.
pub struct WebView {
    inner: Rc<Inner>,
    _wake: gpui::Task<()>,
    browser_blur: Option<gpui::Subscription>,
}

impl gpui::Focusable for WebView {
    fn focus_handle(&self, _: &App) -> gpui::FocusHandle {
        self.inner.focus.clone()
    }
}

/// How close to the screen the host says the view is. A list knows; the view
/// can't, since an element that isn't painted is never laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reach {
    /// Off-screen and not about to come back: once it isn't painted either,
    /// the engine may release it.
    Far,
    /// About to scroll in (or just scrolled out): keep it live, and open it
    /// now if it never was, at the width it will be laid out at.
    Near { width: Pixels },
}

/// Emitted when the page's content height changes, painted or not. A
/// virtualized list should remeasure the row, so that a view that loaded
/// off-screen doesn't change height under the user when it scrolls in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeightChanged;

impl EventEmitter<HeightChanged> for WebView {}

impl WebView {
    pub fn new(engine: Rc<dyn Engine>, page: Page, cx: &mut App) -> Entity<WebView> {
        cx.new(|cx| {
            let (tx, mut rx) = mpsc::unbounded::<()>();
            let inner = Rc::new(Inner {
                engine,
                browser: RefCell::new(None),
                browser_viewport: Cell::new(None),
                before_input: RefCell::new(None),
                changed: RefCell::new(None),
                focus: cx.focus_handle(),
                page: RefCell::new(page),
                view: RefCell::new(None),
                tx,
                wake_pending: Rc::new(Cell::new(false)),
                viewport: Cell::new(None),
                visible: Cell::new(false),
                painted: Cell::new(false),
                near: Cell::new(false),
                content_height: Cell::new(None),
                cursor: Cell::new(Cursor::Arrow),
                image: RefCell::new(None),
                retired: RefCell::new(Vec::new()),
                hovered: Cell::new(false),
                pointer: Cell::new(None),
                pressed: Cell::new(false),
                frames: Cell::new(0),
            });
            // `wake` is a plain Fn the engine may call from anywhere on the main
            // thread (even inside one of our own calls into it), so it only
            // queues; this task takes the updates (painted or not, so an
            // off-screen view is current when it scrolls in) and notifies.
            let pending = inner.wake_pending.clone();
            let task = cx.spawn(async move |this, cx| {
                while rx.next().await.is_some() {
                    pending.set(false);
                    let updated = this.update(cx, |web: &mut WebView, cx| {
                        if web.inner.take_updates() {
                            cx.emit(HeightChanged);
                        }
                        cx.notify();
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            });
            WebView {
                inner,
                _wake: task,
                browser_blur: None,
            }
        })
    }

    /// Realize one service-owned browser page and draw that exact native view.
    pub fn browser(
        engine: Rc<dyn Engine>,
        url: &str,
        viewport: BrowserViewport,
        before_input: Rc<dyn Fn(Input)>,
        changed: Rc<dyn Fn(&BrowserState)>,
        cx: &mut App,
    ) -> Result<Entity<Self>, String> {
        let web = Self::new(
            engine.clone(),
            Page {
                html: String::new(),
                theme_css: String::new(),
            },
            cx,
        );
        web.update(cx, |web, _| {
            let native: Rc<dyn BrowserView> =
                Rc::from(engine.open_browser(url, viewport, web.inner.wake())?);
            native.set_visible(false);
            *web.inner.browser.borrow_mut() = Some(native);
            web.inner.browser_viewport.set(Some(viewport));
            *web.inner.before_input.borrow_mut() = Some(before_input);
            *web.inner.changed.borrow_mut() = Some(changed);
            Ok::<_, String>(())
        })?;
        Ok(web)
    }

    pub fn browser_handle(&self) -> Option<Rc<dyn BrowserView>> {
        self.inner.browser.borrow().clone()
    }

    /// Act on the page as the operator, on the way every key and click on
    /// it takes.
    pub fn act(&self, input: Input) {
        self.inner.input(input);
    }

    /// Whether the browser host is currently painted in a window.
    pub fn browser_visible(&self) -> bool {
        self.inner.browser.borrow().is_some() && self.inner.visible.get()
    }

    /// Resample after the Server acknowledges a new document generation.
    /// A native page may already have finished loading without another wake.
    pub fn refresh_browser_state(&mut self, cx: &mut Context<Self>) {
        self.inner.take_updates();
        cx.notify();
    }

    /// Restyle the live page.
    pub fn set_theme(&mut self, theme_css: String, cx: &mut Context<Self>) {
        if self.inner.page.borrow().theme_css == theme_css {
            return;
        }
        self.inner.page.borrow_mut().theme_css = theme_css.clone();
        if let Some(view) = self.inner.view.borrow().as_ref() {
            view.set_theme(&theme_css);
        }
        cx.notify();
    }

    /// Replace the page's HTML (see `View::set_html`): the page reloads, and
    /// the last frame stays up until the new one is laid out.
    pub fn set_html(&mut self, html: String, cx: &mut Context<Self>) {
        if self.inner.page.borrow().html == html {
            return;
        }
        self.inner.page.borrow_mut().html = html.clone();
        if let Some(view) = self.inner.view.borrow().as_ref() {
            view.set_html(&html);
        }
        cx.notify();
    }

    /// Say how close to the screen the view is (see [`Reach`]). Call it as the
    /// view scrolls; it only acts on changes.
    pub fn set_reach(&mut self, reach: Reach, window: &Window, _cx: &mut Context<Self>) {
        match reach {
            Reach::Near { width } => {
                self.inner.near.set(true);
                let width = f32::from(width).round();
                if width >= 1.0 && !self.inner.painted.get() {
                    self.inner.show_at(Viewport {
                        width: width as u32,
                        scale: window.scale_factor(),
                    });
                }
            }
            Reach::Far => {
                self.inner.near.set(false);
                if !self.inner.painted.get() {
                    self.inner.hide();
                }
            }
        }
    }

    /// Frames taken from the engine so far.
    #[cfg(test)]
    pub fn frames(&self) -> u64 {
        self.inner.frames.get()
    }
}

impl Render for WebView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.inner.take_updates() {
            cx.emit(HeightChanged);
        }
        let element = WebViewElement {
            inner: self.inner.clone(),
        };
        if self.inner.browser.borrow().is_none() {
            return element.into_any_element();
        }
        if self.browser_blur.is_none() {
            self.browser_blur = Some(cx.on_blur(&self.inner.focus, window, |view, window, _| {
                if blur_leaves(view.inner.pressed.get(), window.is_window_active()) {
                    view.inner.leave(Leaving::Blurred, Some(&*window));
                    view.inner.pressed.set(false);
                }
            }));
        }
        let down = self.inner.clone();
        let up = self.inner.clone();
        div()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .key_context(ferrite_ui::keymap::BROWSER)
            .track_focus(&self.inner.focus)
            .on_key_down(move |event, _, cx| {
                down.input(Input::Key {
                    key: event.keystroke.key.clone(),
                    text: event.keystroke.key_char.clone(),
                    down: true,
                    modifiers: modifiers(event.keystroke.modifiers),
                });
                cx.stop_propagation();
            })
            .on_key_up(move |event, _, cx| {
                up.input(Input::Key {
                    key: event.keystroke.key.clone(),
                    text: None,
                    down: false,
                    modifiers: modifiers(event.keystroke.modifiers),
                });
                cx.stop_propagation();
            })
            .child(element)
            .into_any_element()
    }
}

struct Inner {
    engine: Rc<dyn Engine>,
    browser: RefCell<Option<Rc<dyn BrowserView>>>,
    browser_viewport: Cell<Option<BrowserViewport>>,
    before_input: RefCell<Option<Rc<dyn Fn(Input)>>>,
    changed: RefCell<Option<Rc<dyn Fn(&BrowserState)>>>,
    focus: gpui::FocusHandle,
    page: RefCell<Page>,
    view: RefCell<Option<Box<dyn View>>>,
    tx: mpsc::UnboundedSender<()>,
    wake_pending: Rc<Cell<bool>>,
    /// What the view was last opened or resized to.
    viewport: Cell<Option<Viewport>>,
    /// What the view was last told about its visibility.
    visible: Cell<bool>,
    /// The element was painted in the last frame (its `Presence` lives).
    painted: Cell<bool>,
    /// The host says the view is near the screen ([`Reach::Near`]).
    near: Cell<bool>,
    content_height: Cell<Option<u32>>,
    cursor: Cell<Cursor>,
    image: RefCell<Option<Shown>>,
    /// Replaced images, dropped from the atlas on the next paint.
    retired: RefCell<Vec<Arc<RenderImage>>>,
    hovered: Cell<bool>,
    /// Where the last move into the view was in the window. Windows repeats
    /// WM_MOUSEMOVE for a cursor that has not moved; a repeat is not input.
    pointer: Cell<Option<Point<Pixels>>>,
    /// A button went down over the view and hasn't come up: moves and the
    /// release go to the page wherever the pointer is.
    pressed: Cell<bool>,
    frames: Cell<u64>,
}

/// The frame on screen.
struct Shown {
    image: Arc<RenderImage>,
    /// Device pixels per logical pixel when it was taken.
    scale: f32,
}

impl Inner {
    fn wake(&self) -> web::Wake {
        let tx = self.tx.clone();
        let pending = self.wake_pending.clone();
        Box::new(move || {
            if !pending.replace(true) {
                let _ = tx.unbounded_send(());
            }
        })
    }

    /// Take what the engine has; true if the content height changed.
    fn take_updates(&self) -> bool {
        if let Some(browser) = self.browser.borrow().as_ref() {
            if let Some(changed) = self.changed.borrow().as_ref() {
                changed(&browser.state());
            }
        }
        let browser = self.browser.borrow();
        let updates = match browser.as_ref() {
            Some(browser) => browser.take(),
            None => match self.view.borrow().as_ref() {
                Some(view) => view.take(),
                None => return false,
            },
        };
        let mut height_changed = false;
        if let Some(height) = updates.content_height {
            height_changed = self.content_height.replace(Some(height)) != Some(height);
        }
        if let Some(cursor) = updates.cursor {
            self.cursor.set(cursor);
        }
        if let Some(frame) = updates.frame {
            self.frames.set(self.frames.get() + 1);
            FRAMES_TAKEN.with(|n| n.set(n.get() + 1));
            let scale = self
                .browser_viewport
                .get()
                .map(|v| v.scale)
                .or_else(|| self.viewport.get().map(|v| v.scale))
                .unwrap_or(1.0);
            let shown = Shown {
                image: to_image(frame),
                scale,
            };
            if let Some(old) = self.image.borrow_mut().replace(shown) {
                self.retired.borrow_mut().push(old.image);
            }
        }
        height_changed
    }

    /// Open the view, or bring it to `viewport`; and mark it visible.
    fn show_at(&self, viewport: Viewport) {
        let mut view = self.view.borrow_mut();
        match view.as_ref() {
            None => {
                let page = self.page.borrow().clone();
                *view = Some(self.engine.open(page, viewport, self.wake()));
                self.viewport.set(Some(viewport));
                self.visible.set(true);
            }
            Some(open) => {
                if self.viewport.get() != Some(viewport) {
                    open.resize(viewport);
                    self.viewport.set(Some(viewport));
                }
                if !self.visible.get() {
                    open.set_visible(true);
                    self.visible.set(true);
                }
            }
        }
    }

    /// The element stopped being painted. The view stays live if near.
    fn unpainted(&self) {
        self.painted.set(false);
        if self.hovered.replace(false) {
            self.leave(Leaving::Unpainted, None);
        }
        if !self.near.get() {
            self.hide();
        }
    }

    fn hide(&self) {
        if !self.visible.replace(false) {
            return;
        }
        if let Some(browser) = self.browser.borrow().as_ref() {
            browser.set_visible(false);
        }
        if let Some(view) = self.view.borrow().as_ref() {
            view.set_visible(false);
        }
    }

    /// Tell the page the pointer left it, for `why`; the boundaries trace
    /// records which (`browser-smoke`).
    fn leave(&self, why: Leaving, window: Option<&Window>) {
        #[cfg(feature = "browser-smoke")]
        if self.browser.borrow().is_some() {
            crate::visual::hold_trace::record(serde_json::json!({
                "kind": "leave",
                "source": format!("{why:?}"),
                "pressed": self.pressed.get(),
                "window_active": window.map(Window::is_window_active),
            }));
        }
        #[cfg(not(feature = "browser-smoke"))]
        let _ = (why, window);
        self.input(Input::Leave);
    }

    fn input(&self, input: Input) {
        // Pointer cleanup also happens when a preview leaves the element tree.
        // It is not operator intervention and must not invalidate agent work.
        if matches!(input, Input::Leave) {
            self.pointer.set(None);
            if let Some(browser) = self.browser.borrow().as_ref() {
                browser.input(input.clone());
                if let Some(before) = self.before_input.borrow().as_ref() {
                    before(input);
                }
                return;
            }
        }
        if let Some(before) = self.before_input.borrow().as_ref() {
            before(input);
            return;
        }
        let view = self.view.borrow();
        let Some(view) = view.as_ref() else { return };
        view.input(input);
    }

    fn height(&self) -> f32 {
        self.content_height
            .get()
            .map_or(PLACEHOLDER_HEIGHT, |h| h as f32)
    }
}

/// Whether the view losing the keyboard tells the page the pointer left it.
/// A button held on the page keeps the pointer there while the window has
/// the operator: focus moving inside the window is not the pointer moving,
/// and the release still comes to the page (pointer capture). A window that
/// lost the operator may never deliver that release, so there it leaves.
fn blur_leaves(pressed: bool, window_active: bool) -> bool {
    !pressed || !window_active
}

/// Why the element tells the page the pointer left it ([`Inner::leave`]).
#[derive(Clone, Copy, Debug)]
enum Leaving {
    /// The view lost the keyboard.
    Blurred,
    /// A frame was drawn without the element (its `Presence` dropped).
    Unpainted,
    /// The pointer moved off the element with no press held on it.
    MovedOut,
    /// The pointer left the window.
    Exited,
}

/// Lives in the window's element state while the element is painted. Element
/// state nobody touched during a frame is dropped when that frame is done, so
/// this drops exactly when a frame was drawn without the web view.
struct Presence(Weak<Inner>);

impl Drop for Presence {
    fn drop(&mut self) {
        if let Some(inner) = self.0.upgrade() {
            inner.unpainted();
        }
    }
}

struct WebViewElement {
    inner: Rc<Inner>,
}

impl IntoElement for WebViewElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for WebViewElement {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::Name("web-view".into()))
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = if self.inner.browser.borrow().is_some() {
            relative(1.).into()
        } else {
            px(self.inner.height()).into()
        };
        style.flex_shrink = 0.;
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _cx: &mut App,
    ) -> Hitbox {
        let width = f32::from(bounds.size.width).round();
        if width >= 1.0 {
            self.inner.painted.set(true);
            if let Some(browser) = self.inner.browser.borrow().as_ref() {
                let viewport = BrowserViewport {
                    width: width as u32,
                    height: f32::from(bounds.size.height).round().max(1.) as u32,
                    scale: window.scale_factor(),
                };
                if self.inner.browser_viewport.replace(Some(viewport)) != Some(viewport) {
                    browser.resize_browser(viewport);
                }
                if !self.inner.visible.replace(true) {
                    browser.set_visible(true);
                }
            } else {
                self.inner.show_at(Viewport {
                    width: width as u32,
                    scale: window.scale_factor(),
                });
            }
        }
        let weak = Rc::downgrade(&self.inner);
        window
            .with_element_state::<Presence, _>(id.expect("web views have an id"), |presence, _| {
                ((), presence.unwrap_or_else(|| Presence(weak)))
            });
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        _cx: &mut App,
    ) {
        for old in self.inner.retired.borrow_mut().drain(..) {
            let _ = window.drop_image(old);
        }

        match self.inner.image.borrow().as_ref() {
            Some(shown) => {
                let image_size = shown.image.size(0);
                let logical = size(
                    px(image_size.width.0 as f32 / shown.scale),
                    px(image_size.height.0 as f32 / shown.scale),
                );
                let image_bounds = Bounds {
                    origin: bounds.origin,
                    size: logical,
                };
                let _ = window.paint_image(
                    bounds,
                    image_bounds,
                    Corners::default(),
                    shown.image.clone(),
                    0,
                    false,
                );
            }
            None => window.paint_quad(fill(bounds, hsla(0., 0., 0.5, 0.06))),
        }

        window.set_cursor_style(cursor_style(self.inner.cursor.get()), hitbox);

        let origin = bounds.origin;
        let local = move |p: Point<Pixels>| {
            let p = p - origin;
            (f32::from(p.x), f32::from(p.y))
        };

        if self.inner.browser.borrow().is_some() {
            let inner = self.inner.clone();
            let hb = hitbox.clone();
            window.on_mouse_event(move |event: &gpui::ScrollWheelEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || !hb.is_hovered(window) {
                    return;
                }
                let (x, y) = local(event.position);
                let delta = event.delta.pixel_delta(window.line_height());
                inner.input(Input::Wheel {
                    x,
                    y,
                    dx: f32::from(delta.x),
                    dy: f32::from(delta.y),
                    modifiers: modifiers(event.modifiers),
                });
                cx.stop_propagation();
            });
        }

        let inner = self.inner.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if hb.is_hovered(window) || inner.pressed.get() {
                inner.hovered.set(true);
                if inner.pointer.replace(Some(event.position)) == Some(event.position)
                    && !inner.pressed.get()
                {
                    return;
                }
                let (x, y) = local(event.position);
                inner.input(Input::Move {
                    x,
                    y,
                    modifiers: modifiers(event.modifiers),
                });
            } else if inner.hovered.replace(false) {
                inner.leave(Leaving::MovedOut, Some(&*window));
            }
        });

        let inner = self.inner.clone();
        window.on_mouse_event(move |_: &MouseExitEvent, phase, window, _| {
            if phase == DispatchPhase::Bubble && inner.hovered.replace(false) {
                inner.leave(Leaving::Exited, Some(&*window));
            }
        });

        let inner = self.inner.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _cx| {
            if phase != DispatchPhase::Bubble || !hb.is_hovered(window) {
                return;
            }
            let Some(button) = button(event.button) else {
                return;
            };
            if inner.browser.borrow().is_some() {
                window.focus(&inner.focus, _cx);
            }
            inner.pressed.set(true);
            let (x, y) = local(event.position);
            inner.input(Input::Down {
                x,
                y,
                button,
                clicks: event.click_count as u32,
                modifiers: modifiers(event.modifiers),
            });
        });

        let inner = self.inner.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
            // Capture dispatch precedes Bubble. Clearing here during Capture
            // loses an outside release before the Bubble handler can send it.
            if phase != DispatchPhase::Bubble {
                return;
            }
            let captured = inner.pressed.replace(false);
            if !(captured || hb.is_hovered(window)) {
                return;
            }
            let Some(button) = button(event.button) else {
                return;
            };
            let (x, y) = local(event.position);
            inner.input(Input::Up {
                x,
                y,
                button,
                clicks: event.click_count as u32,
                modifiers: modifiers(event.modifiers),
            });
        });
    }
}

/// BGRA bytes are exactly what `RenderImage` holds (it is BGRA despite the
/// `Rgba` buffer type), so this is a move, not a conversion.
fn to_image(frame: Frame) -> Arc<RenderImage> {
    let buffer = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)
        .expect("a frame is width * height * 4 bytes");
    Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]))
}

fn cursor_style(cursor: Cursor) -> CursorStyle {
    match cursor {
        Cursor::Arrow => CursorStyle::Arrow,
        Cursor::Pointer => CursorStyle::PointingHand,
        Cursor::Text => CursorStyle::IBeam,
        Cursor::Grab => CursorStyle::OpenHand,
        Cursor::Grabbing => CursorStyle::ClosedHand,
        Cursor::Crosshair => CursorStyle::Crosshair,
        Cursor::NotAllowed => CursorStyle::OperationNotAllowed,
    }
}

fn button(button: gpui::MouseButton) -> Option<web::MouseButton> {
    match button {
        gpui::MouseButton::Left => Some(web::MouseButton::Left),
        gpui::MouseButton::Middle => Some(web::MouseButton::Middle),
        gpui::MouseButton::Right => Some(web::MouseButton::Right),
        _ => None,
    }
}

fn modifiers(m: gpui::Modifiers) -> web::Modifiers {
    web::Modifiers {
        shift: m.shift,
        control: m.control,
        alt: m.alt,
        command: m.platform,
    }
}

thread_local! {
    /// Frames every web view took, for captures waiting on pages to draw.
    static FRAMES_TAKEN: Cell<u64> = const { Cell::new(0) };
}

/// Frames every web view on this thread has taken so far.
pub fn frames_taken() -> u64 {
    FRAMES_TAKEN.with(Cell::get)
}

/// Drive `engine` for the life of the app: call [`Engine::pump`], sleep for as
/// long as it asks, repeat. Start it once. The pump runs in a foreground task,
/// never inside a GPUI update: CEF's message-loop work may spin the native run
/// loop, and GPUI callbacks would then re-enter a borrowed `App`.
pub fn pump(engine: Rc<dyn Engine>, cx: &mut App) {
    cx.spawn(async move |cx| loop {
        let wait = engine.pump().max(MIN_PUMP);
        cx.background_executor().timer(wait).await;
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visual::web::fake::{Call, FakeEngine, CONTENT_HEIGHT};
    use gpui::{
        div, point, Modifiers, MouseButton, ParentElement, Styled, TestAppContext,
        VisualTestContext,
    };

    const LEFT: f32 = 30.;
    const TOP: f32 = 50.;

    struct Host {
        web: Entity<WebView>,
        shown: bool,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let root = div()
                .size_full()
                .flex()
                .flex_col()
                .pl(px(LEFT))
                .pr(px(10.))
                .pt(px(TOP));
            if self.shown {
                root.child(self.web.clone())
            } else {
                root
            }
        }
    }

    fn fixture(cx: &mut TestAppContext) -> (Rc<FakeEngine>, Entity<Host>, &mut VisualTestContext) {
        fixture_with(cx, FakeEngine::new(), true)
    }

    fn fixture_with(
        cx: &mut TestAppContext,
        engine: FakeEngine,
        shown: bool,
    ) -> (Rc<FakeEngine>, Entity<Host>, &mut VisualTestContext) {
        let engine = Rc::new(engine);
        let dyn_engine: Rc<dyn Engine> = engine.clone();
        let page = Page {
            html: String::new(),
            theme_css: ":root{--ferrite-bg:#000}".into(),
        };
        let (host, cx) = cx.add_window_view(|_, cx| Host {
            web: WebView::new(dyn_engine, page, cx),
            shown,
        });
        cx.simulate_resize(size(px(400.), px(600.)));
        cx.run_until_parked();
        (engine, host, cx)
    }

    fn set_shown(host: &Entity<Host>, shown: bool, cx: &mut VisualTestContext) {
        host.update(cx, |h, cx| {
            h.shown = shown;
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn set_reach(host: &Entity<Host>, reach: Reach, cx: &mut VisualTestContext) {
        let web = host.read_with(cx, |h, _| h.web.clone());
        cx.update(|window, cx| web.update(cx, |w, cx| w.set_reach(reach, window, cx)));
        cx.run_until_parked();
    }

    /// The element's frame and height, as it would draw them now.
    fn on_screen(
        host: &Entity<Host>,
        cx: &mut VisualTestContext,
    ) -> (Option<Arc<RenderImage>>, f32) {
        let web = host.read_with(cx, |h, _| h.web.clone());
        cx.update(|_, cx| {
            let inner = web.read(cx).inner.clone();
            let image = inner.image.borrow().as_ref().map(|s| s.image.clone());
            (image, inner.height())
        })
    }

    /// The width the fixture lays the view out at.
    const LAID_OUT: f32 = 400. - LEFT - 10.;

    fn opened(engine: &FakeEngine) -> Viewport {
        engine
            .journal()
            .iter()
            .find_map(|c| match c {
                Call::Open(v) => Some(*v),
                _ => None,
            })
            .expect("the element opened a view")
    }

    fn inputs(engine: &FakeEngine) -> Vec<Input> {
        engine
            .journal()
            .into_iter()
            .filter_map(|c| match c {
                Call::Input(i) => Some(i),
                _ => None,
            })
            .collect()
    }

    #[gpui::test]
    fn it_opens_a_view_at_its_width_and_draws_the_first_frame(cx: &mut TestAppContext) {
        let (engine, host, cx) = fixture(cx);
        let scale = cx.update(|window, _| window.scale_factor());
        let viewport = engine
            .journal()
            .iter()
            .rev()
            .find_map(|c| match c {
                Call::Open(v) | Call::Resize(v) => Some(*v),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            viewport,
            Viewport {
                width: 400 - 30 - 10,
                scale
            }
        );
        let web = host.read_with(cx, |h, _| h.web.clone());
        assert!(web.read_with(cx, |w, _| w.frames()) >= 1);
        let (height, painted) = cx.update(|window, cx| {
            let inner = web.read(cx).inner.clone();
            let image = inner.image.borrow().as_ref().unwrap().image.clone();
            (inner.height(), window.has_image_atlas_entry(&image))
        });
        assert_eq!(
            height, CONTENT_HEIGHT as f32,
            "sized by the page, not the placeholder"
        );
        assert!(painted, "the frame was uploaded and drawn");
    }

    #[gpui::test]
    fn it_forwards_moves_in_view_coordinates_and_leaves(cx: &mut TestAppContext) {
        let (engine, _host, cx) = fixture(cx);
        let _ = opened(&engine);
        cx.simulate_mouse_move(
            point(px(LEFT + 15.), px(TOP + 20.)),
            None,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(point(px(5.), px(5.)), None, Modifiers::default());
        assert_eq!(
            inputs(&engine),
            [
                Input::Move {
                    x: 15.,
                    y: 20.,
                    modifiers: web::Modifiers::default()
                },
                Input::Leave,
            ]
        );
    }

    #[gpui::test]
    fn a_pointer_resting_over_the_view_moves_it_once(cx: &mut TestAppContext) {
        let (engine, _host, cx) = fixture(cx);
        let _ = opened(&engine);
        let resting = point(px(LEFT + 15.), px(TOP + 20.));
        // Windows repeats WM_MOUSEMOVE for a cursor that has not moved.
        for _ in 0..3 {
            cx.simulate_mouse_move(resting, None, Modifiers::default());
        }
        cx.simulate_mouse_move(point(px(5.), px(5.)), None, Modifiers::default());
        cx.simulate_mouse_move(resting, None, Modifiers::default());
        let m = web::Modifiers::default();
        assert_eq!(
            inputs(&engine),
            [
                Input::Move { x: 15., y: 20., modifiers: m },
                Input::Leave,
                Input::Move { x: 15., y: 20., modifiers: m },
            ]
        );
    }

    #[gpui::test]
    fn clicks_carry_view_coordinates_and_count(cx: &mut TestAppContext) {
        let (engine, _host, cx) = fixture(cx);
        cx.simulate_click(point(px(LEFT + 40.), px(TOP + 2.)), Modifiers::default());
        let clicks: Vec<_> = inputs(&engine)
            .into_iter()
            .filter(|i| !matches!(i, Input::Move { .. }))
            .collect();
        let m = web::Modifiers::default();
        assert_eq!(
            clicks,
            [
                Input::Down {
                    x: 40.,
                    y: 2.,
                    button: web::MouseButton::Left,
                    clicks: 1,
                    modifiers: m
                },
                Input::Up {
                    x: 40.,
                    y: 2.,
                    button: web::MouseButton::Left,
                    clicks: 1,
                    modifiers: m
                },
            ]
        );
    }

    #[gpui::test]
    fn it_hides_the_view_when_not_drawn_and_shows_it_again(cx: &mut TestAppContext) {
        let (engine, host, cx) = fixture(cx);
        host.update(cx, |h, cx| {
            h.shown = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(engine.journal().last(), Some(&Call::Visible(false)));
        host.update(cx, |h, cx| {
            h.shown = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(engine.journal().contains(&Call::Visible(true)));
        assert!(
            !engine.journal().contains(&Call::Close),
            "hidden, not closed"
        );
    }

    #[gpui::test]
    fn a_near_view_opens_before_it_is_painted_with_its_height_ready(cx: &mut TestAppContext) {
        let (engine, host, cx) = fixture_with(cx, FakeEngine::new(), false);
        assert!(
            engine.journal().is_empty(),
            "not painted, not near: nothing opened"
        );
        let web = host.read_with(cx, |h, _| h.web.clone());
        let heights = Rc::new(Cell::new(0));
        let counter = heights.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&web, move |_, _: &HeightChanged, _| {
                counter.set(counter.get() + 1)
            })
        });

        set_reach(
            &host,
            Reach::Near {
                width: px(LAID_OUT),
            },
            cx,
        );
        let scale = cx.update(|window, _| window.scale_factor());
        assert_eq!(
            engine.journal(),
            [Call::Open(Viewport {
                width: LAID_OUT as u32,
                scale
            })]
        );
        let (image, height) = on_screen(&host, cx);
        assert!(
            image.is_some(),
            "the first frame is taken before the view is ever painted"
        );
        assert_eq!(height, CONTENT_HEIGHT as f32);
        assert_eq!(heights.get(), 1, "the list is told to remeasure the row");

        // Scrolling in at that width costs nothing: no resize, no new frame.
        set_shown(&host, true, cx);
        assert_eq!(engine.journal().len(), 1, "{:?}", engine.journal());
        assert!(Arc::ptr_eq(
            &on_screen(&host, cx).0.unwrap(),
            &image.unwrap()
        ));
    }

    #[gpui::test]
    fn a_near_view_stays_live_when_scrolled_out_and_a_far_one_is_hidden(cx: &mut TestAppContext) {
        let (engine, host, cx) = fixture(cx);
        set_reach(
            &host,
            Reach::Near {
                width: px(LAID_OUT),
            },
            cx,
        );
        set_shown(&host, false, cx);
        assert!(
            !engine.journal().contains(&Call::Visible(false)),
            "near: still live"
        );
        set_reach(&host, Reach::Far, cx);
        assert_eq!(engine.journal().last(), Some(&Call::Visible(false)));
        // Painted again while far: shown (painting wins).
        set_shown(&host, true, cx);
        assert_eq!(engine.journal().last(), Some(&Call::Visible(true)));
    }

    #[gpui::test]
    fn a_released_view_keeps_its_frame_and_height_until_it_reloads(cx: &mut TestAppContext) {
        let (engine, host, cx) = fixture_with(cx, FakeEngine::with_grace(Duration::ZERO), true);
        let (frozen, height) = on_screen(&host, cx);
        set_shown(&host, false, cx);
        engine.pump();
        assert!(engine.journal().contains(&Call::Released));
        assert_eq!(engine.live_views(), 0);
        let (image, kept) = on_screen(&host, cx);
        assert!(
            Arc::ptr_eq(&image.unwrap(), frozen.as_ref().unwrap()),
            "the last frame is kept"
        );
        assert_eq!(kept, height);

        // Pre-opening brings it back before it is painted.
        set_reach(
            &host,
            Reach::Near {
                width: px(LAID_OUT),
            },
            cx,
        );
        assert_eq!(engine.journal().last(), Some(&Call::Reopened));
        assert_eq!(engine.live_views(), 1);
        let (reloaded, after) = on_screen(&host, cx);
        assert!(
            !Arc::ptr_eq(&reloaded.unwrap(), &frozen.unwrap()),
            "a fresh frame replaced it"
        );
        assert_eq!(after, height, "no height jump");
        assert!(!engine.journal().contains(&Call::Close));
    }

    #[gpui::test]
    fn steady_redraws_neither_flap_visibility_nor_ask_for_frames(cx: &mut TestAppContext) {
        let (engine, host, cx) = fixture(cx);
        let web = host.read_with(cx, |h, _| h.web.clone());
        let frames = web.read_with(cx, |w, _| w.frames());
        let calls = engine.journal().len();
        for _ in 0..3 {
            host.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        assert_eq!(
            engine.journal().len(),
            calls,
            "{:?}",
            &engine.journal()[calls..]
        );
        assert_eq!(web.read_with(cx, |w, _| w.frames()), frames);
    }

    /// A browser page in the test window, and what it handed its owner as
    /// operator input (`before_input`), in order.
    fn browser_page(cx: &mut TestAppContext) -> (Rc<RefCell<Vec<Input>>>, &mut VisualTestContext) {
        let engine = Rc::new(FakeEngine::new());
        let handed = Rc::new(RefCell::new(Vec::new()));
        let queue = handed.clone();
        let (_host, cx) = cx.add_window_view(|_, cx| Host {
            web: WebView::browser(
                engine.clone(),
                "http://localhost:5173/",
                BrowserViewport {
                    width: 1,
                    height: 1,
                    scale: 1.,
                },
                Rc::new(move |input| queue.borrow_mut().push(input)),
                Rc::new(|_| {}),
                cx,
            )
            .unwrap(),
            shown: true,
        });
        cx.simulate_resize(size(px(500.), px(700.)));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (handed, cx)
    }

    fn kinds(inputs: &[Input]) -> Vec<&'static str> {
        inputs
            .iter()
            .map(|input| match input {
                Input::Move { .. } => "move",
                Input::Down { .. } => "down",
                Input::Up { .. } => "up",
                Input::Leave => "leave",
                _ => "other",
            })
            .collect()
    }

    #[gpui::test]
    fn a_press_on_the_page_outlasts_the_keyboard_moving_elsewhere_in_the_window(
        cx: &mut TestAppContext,
    ) {
        let (handed, cx) = browser_page(cx);
        let on_page = point(px(LEFT + 15.), px(TOP + 20.));
        cx.simulate_mouse_move(on_page, None, Modifiers::default());
        cx.simulate_mouse_down(on_page, MouseButton::Left, Modifiers::default());
        let _elsewhere = cx.update(|window, cx| {
            assert!(window.is_window_active(), "the window has the operator");
            let elsewhere = cx.focus_handle();
            window.focus(&elsewhere, cx);
            elsewhere
        });
        cx.run_until_parked();
        assert_eq!(kinds(&handed.borrow()), ["move", "down"], "the press holds");
        cx.simulate_mouse_up(point(px(5.), px(5.)), MouseButton::Left, Modifiers::default());
        assert_eq!(
            kinds(&handed.borrow()),
            ["move", "down", "up"],
            "the release, off the page, still ends it on the page"
        );
    }

    #[gpui::test]
    fn a_press_on_the_page_ends_when_the_window_loses_the_operator(cx: &mut TestAppContext) {
        let (handed, cx) = browser_page(cx);
        let on_page = point(px(LEFT + 15.), px(TOP + 20.));
        cx.simulate_mouse_move(on_page, None, Modifiers::default());
        cx.simulate_mouse_down(on_page, MouseButton::Left, Modifiers::default());
        cx.deactivate_window();
        assert_eq!(kinds(&handed.borrow()), ["move", "down", "leave"]);
    }

    #[gpui::test]
    fn window_resizes_resize_the_view(cx: &mut TestAppContext) {
        let (engine, _host, cx) = fixture(cx);
        cx.simulate_resize(size(px(500.), px(600.)));
        cx.run_until_parked();
        let scale = cx.update(|window, _| window.scale_factor());
        assert!(engine
            .journal()
            .contains(&Call::Resize(Viewport { width: 460, scale })));
    }
    #[gpui::test]
    fn browser_preview_draws_the_service_handle_and_queues_input_before_dispatch(
        cx: &mut TestAppContext,
    ) {
        let engine = Rc::new(FakeEngine::new());
        let pending = Rc::new(RefCell::new(Vec::new()));
        let queue = pending.clone();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let states = observed.clone();
        let (host, cx) = cx.add_window_view(|_, cx| Host {
            web: WebView::browser(
                engine.clone(),
                "http://localhost:5173/",
                BrowserViewport {
                    width: 1,
                    height: 1,
                    scale: 1.,
                },
                Rc::new(move |input| queue.borrow_mut().push(input)),
                Rc::new(move |state| states.borrow_mut().push(state.clone())),
                cx,
            )
            .unwrap(),
            shown: true,
        });
        cx.simulate_resize(size(px(500.), px(700.)));
        cx.run_until_parked();
        let scale = cx.update(|window, _| window.scale_factor());
        assert!(engine
            .journal()
            .contains(&Call::BrowserResize(BrowserViewport {
                width: 460,
                height: 650,
                scale
            })));
        let web = host.read_with(cx, |host, _| host.web.clone());
        let native = web.read_with(cx, |web, _| web.browser_handle().unwrap());
        let before = web.read_with(cx, |web, _| web.frames());
        assert_eq!(engine.live_views(), 1);
        cx.simulate_mouse_move(
            point(px(LEFT + 15.), px(TOP + 20.)),
            None,
            Modifiers::default(),
        );
        assert!(
            inputs(&engine).is_empty(),
            "input waits for the service authorization callback"
        );
        let queued = std::mem::take(&mut *pending.borrow_mut());
        assert_eq!(
            queued,
            [Input::Move {
                x: 15.,
                y: 20.,
                modifiers: web::Modifiers::default()
            }]
        );
        for input in queued {
            native.input(input);
        }
        cx.run_until_parked();
        assert_eq!(
            engine.live_views(),
            1,
            "dispatch uses the same page drawn by the preview"
        );
        assert!(
            web.read_with(cx, |web, _| web.frames()) > before,
            "the exact page produces the updated frame"
        );
        native.navigate("http://localhost:5173/first").unwrap();
        native.navigate("http://localhost:5173/final").unwrap();
        cx.run_until_parked();
        let settled = observed.borrow().last().cloned().unwrap();
        assert_eq!(settled.url, "http://localhost:5173/final");
        assert!(
            !settled.loading,
            "rapid navigation publishes its settled state"
        );
        observed.borrow_mut().clear();
        web.update(cx, |web, cx| web.refresh_browser_state(cx));
        assert_eq!(
            observed.borrow().last(),
            Some(&settled),
            "a service generation ACK can resample even after the native page has stopped waking"
        );
        set_shown(&host, false, cx);
        assert!(
            pending
                .borrow()
                .iter()
                .all(|input| matches!(input, Input::Leave)),
            "hiding only requests pointer/gesture cleanup, never new operator input"
        );
        assert!(engine.journal().contains(&Call::Visible(false)));
    }
}

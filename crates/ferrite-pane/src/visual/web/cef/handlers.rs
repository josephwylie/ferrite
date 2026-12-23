//! The CEF callbacks.
//!
//! Threads: the app/browser-process, render, display, life-span, context-menu
//! and dialog handlers, and `RequestHandler::on_before_browse`, run on the
//! browser process's UI thread (= the host's main thread, since the message
//! loop is pumped from there). `on_schedule_message_pump_work` may run on any
//! thread. The resource-request and resource handlers run on CEF's IO thread.
//! So everything here shares state through `Arc` + atomics/mutexes, and never
//! calls into the host: frames and updates are parked in [`ViewState`] and the
//! engine wakes the host from `pump()`.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use cef::*;

use super::{document, input, Global, PageDoc, ViewState, MAX_HEIGHT, SCHEME};
use crate::visual::web::{DialogKind, DialogRequest, Frame as WebFrame, PageContext};

/// The native cursor `on_cursor_change` is handed (unused: the view reports
/// the cursor's kind, and the host draws its own).
#[cfg(target_os = "macos")]
type NativeCursor = *mut u8;
#[cfg(windows)]
type NativeCursor = CursorHandle;

// ---------------------------------------------------------------------------
// App (every process) and the browser-process handler.

wrap_app! {
    pub(super) struct InlineApp {
        global: Arc<Global>,
    }

    impl App {
        fn on_before_command_line_processing(
            &self,
            process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            let is_browser = process_type.map(|t| t.to_string().is_empty()).unwrap_or(true);
            let Some(command_line) = command_line else { return };
            if !is_browser {
                return;
            }
            for switch in [
                // No windows, dialogs, keychain prompts or first-run UI of its own.
                "no-startup-window",
                "noerrdialogs",
                "hide-crash-restore-bubble",
                "no-first-run",
                // No traffic Chromium would make on its own behalf.
                "disable-background-networking",
                "disable-component-update",
                "disable-sync",
                "disable-default-apps",
                "disable-extensions",
            ] {
                command_line.append_switch(Some(&switch.into()));
            }
            // No pre-warmed spare renderer. Keep the network service in its
            // own sandboxed process: external views share this CEF runtime.
            command_line.append_switch_with_value(
                Some(&"disable-features".into()),
                Some(&"SpareRendererForSitePerProcess".into()),
            );
            // Every page is on the one site `ferrite-view://page`, so this
            // puts all views in a single renderer process instead of one each
            // (~35 MB apiece). Trade-off in NOTES-cef.md ("Memory").
            // FERRITE_CEF_PROCESS_PER_VIEW=1 restores Chromium's default.
            if std::env::var_os("FERRITE_CEF_PROCESS_PER_VIEW").is_none() {
                command_line.append_switch(Some(&"process-per-site".into()));
            }
            // For experiments, e.g. "disable-gpu disable-gpu-compositing"
            // (software compositing: ~65 MB less, no WebGL).
            if let Ok(extra) = std::env::var("FERRITE_CEF_EXTRA_SWITCHES") {
                for s in extra.split_whitespace() {
                    match s.split_once('=') {
                        Some((k, v)) => command_line.append_switch_with_value(Some(&k.into()), Some(&v.into())),
                        None => command_line.append_switch(Some(&s.into())),
                    }
                }
            }
            // Production website logins use the OS keychain. Only an explicit
            // isolated packaged smoke opts into Chromium's mock implementation.
            command_line.remove_switch(Some(&"use-mock-keychain".into()));
            if cfg!(target_os = "macos")
                && std::env::args().any(|argument| {
                    argument == "--visual-smoke"
                        || (cfg!(feature = "browser-smoke")
                            && argument == "--browser-window-smoke"
                            && std::env::var_os("FERRITE_BROWSER_PROFILE").is_some())
                })
                && std::env::var("FERRITE_BROWSER_SMOKE_MOCK_KEYCHAIN").as_deref() == Ok("1")
            {
                command_line.append_switch(Some(&"use-mock-keychain".into()));
            }
            // No global debugging endpoint may expose sealed visuals, even
            // when a developer passed a Chromium switch on the command line.
            for switch in ["remote-debugging-port", "remote-debugging-address", "remote-debugging-pipe"] {
                command_line.remove_switch(Some(&switch.into()));
            }
        }

        /// Runs in every process, so the scheme means the same everywhere.
        fn on_register_custom_schemes(&self, registrar: Option<&mut SchemeRegistrar>) {
            let Some(registrar) = registrar else { return };
            // STANDARD: a real origin (relative URLs, `location`, storage).
            // SECURE: a secure context, like https, so modern APIs work.
            let options = SchemeOptions::STANDARD.get_raw() | SchemeOptions::SECURE.get_raw();
            registrar.add_custom_scheme(Some(&SCHEME.into()), options as i32);
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(ProcessHandler::new(self.global.clone()))
        }
    }
}

wrap_browser_process_handler! {
    struct ProcessHandler {
        global: Arc<Global>,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            self.global.context_ready.store(true, Ordering::SeqCst);
        }

        /// External message pump: CEF asks for `do_message_loop_work` in
        /// `delay_ms`. Any thread. `pump()` turns this into its return value.
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            self.global.schedule(delay_ms);
        }
    }
}

/// Disk-backed contexts initialize asynchronously, unlike the old in-memory
/// context. Never call CreateBrowserSync before CEF acknowledges readiness.
pub(super) fn website_context(ready: Arc<std::sync::atomic::AtomicBool>) -> RequestContextHandler {
    WebsiteContext::new(ready)
}

wrap_request_context_handler! {
    struct WebsiteContext { ready: Arc<std::sync::atomic::AtomicBool> }
    impl RequestContextHandler {
        fn on_request_context_initialized(&self, _context: Option<&mut RequestContext>) {
            self.ready.store(true, Ordering::SeqCst);
        }
    }
}

// ---------------------------------------------------------------------------
// Per-view client.

/// The handlers for one browser of a view; `generation` is that browser's.
pub(super) fn client(
    state: Arc<ViewState>,
    page: Arc<PageDoc>,
    global: Arc<Global>,
    generation: u64,
) -> Client {
    ViewClient::new(
        ViewRender::new(state.clone(), generation),
        ViewDisplay::new(state.clone(), generation),
        ViewLoad::new(state.clone(), generation),
        ViewFind::new(state.clone(), generation),
        ViewLifeSpan::new(global, state.clone(), generation),
        ViewRequests::new(page, state.clone(), generation),
        PageContextMenu::new(state.clone(), generation),
        PageDialogs::new(state, generation),
    )
}

wrap_client! {
    struct ViewClient {
        render: RenderHandler,
        display: DisplayHandler,
        load: LoadHandler,
        find: FindHandler,
        life_span: LifeSpanHandler,
        requests: RequestHandler,
        context_menu: ContextMenuHandler,
        dialogs: JsdialogHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render.clone())
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.display.clone())
        }
        fn load_handler(&self) -> Option<LoadHandler> { Some(self.load.clone()) }
        fn find_handler(&self) -> Option<FindHandler> { Some(self.find.clone()) }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(self.requests.clone())
        }
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(self.context_menu.clone())
        }
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            Some(self.dialogs.clone())
        }
    }
}

wrap_render_handler! {
    struct ViewRender {
        state: Arc<ViewState>,
        generation: u64,
    }

    impl RenderHandler {
        /// The view's size in DIPs: the host's width, the page's height.
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            let Some(rect) = rect else { return };
            let geometry = self.state.geometry();
            *rect = Rect { x: 0, y: 0, width: geometry.width as i32, height: geometry.height as i32 };
        }

        fn screen_info(
            &self,
            _browser: Option<&mut Browser>,
            screen_info: Option<&mut ScreenInfo>,
        ) -> ::std::os::raw::c_int {
            let Some(screen_info) = screen_info else { return 0 };
            let geometry = self.state.geometry();
            let rect = Rect { x: 0, y: 0, width: geometry.width as i32, height: geometry.height as i32 };
            screen_info.device_scale_factor = geometry.scale;
            screen_info.depth = 24;
            screen_info.depth_per_component = 8;
            screen_info.rect = rect.clone();
            screen_info.available_rect = rect;
            1
        }

        fn on_popup_show(&self, _browser: Option<&mut Browser>, show: ::std::os::raw::c_int) {
            if !self.state.external || !self.state.is_current(self.generation) { return; }
            if show == 0 { self.state.clear_popup(); }
            else if self.state.visible.load(Ordering::SeqCst) {
                let mut layers = self.state.layers.lock().unwrap();
                layers.shown = true;
                layers.popup = None;
            }
        }

        fn on_popup_size(&self, _browser: Option<&mut Browser>, rect: Option<&Rect>) {
            if !self.state.external || !self.state.is_current(self.generation) { return; }
            let Some(rect) = rect else { return };
            let mut layers = self.state.layers.lock().unwrap();
            layers.rect = rect.clone();
            layers.popup = None;
        }

        /// The CPU path: CEF hands over the whole view as BGRA in device
        /// pixels. Website select popups are composited into the same bounded
        /// frame; sealed Visuals retain their existing view-only paint path.
        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: ::std::os::raw::c_int,
            height: ::std::os::raw::c_int,
        ) {
            if (type_ != PaintElementType::VIEW
                && !(self.state.external && type_ == PaintElementType::POPUP))
                || buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            // A closing browser, or a page that hasn't laid itself out yet:
            // the host keeps the frame it has.
            if !self.state.is_current(self.generation) || !self.state.loaded.load(Ordering::SeqCst) {
                return;
            }
            if !self.state.visible.load(Ordering::SeqCst) {
                if self.state.trace {
                    eprintln!("ferrite visuals: dropped a paint while hidden");
                }
                return;
            }
            let len = width as usize * height as usize * 4;
            // SAFETY: CEF guarantees `width * height * 4` bytes for the call.
            let bgra = unsafe { std::slice::from_raw_parts(buffer, len) }.to_vec();
            let frame = WebFrame { width: width as u32, height: height as u32, bgra };
            let frame = if self.state.external {
                let geometry = self.state.geometry();
                let mut layers = self.state.layers.lock().unwrap();
                if type_ == PaintElementType::VIEW {
                    layers.view = Some(frame);
                } else if layers.shown {
                    layers.popup = Some(frame);
                } else { return; }
                layers.composite(geometry)
            } else { Some(frame) };
            if let Some(frame) = frame {
                self.state.update(|updates| updates.frame = Some(frame));
            }
            self.state.restyle_unpainted.store(false, Ordering::SeqCst);
        }
    }
}

wrap_display_handler! {
    struct ViewDisplay {
        state: Arc<ViewState>,
        generation: u64,
    }

    impl DisplayHandler {
        fn on_address_change(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            if frame.is_some_and(|frame| frame.is_main() != 0) {
                if let Some(url) = url { self.state.navigation(self.generation, |state| {
                    state.url = url.to_string();
                    if let Some(browser) = browser.as_ref() {
                        state.loading = browser.is_loading() != 0;
                        state.can_back = browser.can_go_back() != 0;
                        state.can_forward = browser.can_go_forward() != 0;
                    }
                }); }
            }
        }
        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let Some(title) = title { self.state.navigation(self.generation, |state| state.title = title.to_string()); }
        }
        /// Carries the host script's height reports (see `document`).
        fn on_console_message(
            &self,
            browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            _source: Option<&CefString>,
            _line: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            if self.state.external { return 0; }
            let Some(height) = message.and_then(|m| document::parse_height(&m.to_string())) else {
                return 0;
            };
            if !self.state.is_current(self.generation) {
                return 1;
            }
            let height = height.clamp(1, MAX_HEIGHT);
            let first = !self.state.loaded.swap(true, Ordering::SeqCst);
            let resized = self.state.set_content_height(height);
            if let Some(host) = browser.and_then(|b| b.host()) {
                if resized {
                    host.was_resized();
                } else if first {
                    // Frames painted before this were dropped; ask for one of
                    // the laid-out page (a resize would have brought one).
                    host.invalidate(PaintElementType::VIEW);
                }
            }
            1
        }

        fn on_cursor_change(
            &self,
            _browser: Option<&mut Browser>,
            _cursor: NativeCursor,
            type_: CursorType,
            _custom_cursor_info: Option<&CursorInfo>,
        ) -> ::std::os::raw::c_int {
            if self.state.is_current(self.generation) {
                self.state.set_cursor(input::cursor(type_));
            }
            1
        }

        /// Off-screen there is no native tooltip; swallow rather than let CEF try.
        fn on_tooltip(
            &self,
            _browser: Option<&mut Browser>,
            _text: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            1
        }
    }
}

wrap_life_span_handler! {
    struct ViewLifeSpan {
        global: Arc<Global>,
        state: Arc<ViewState>,
        generation: u64,
    }

    impl LifeSpanHandler {
        /// Never a native popup window. A website's own window request
        /// (`window.open`, `target=_blank`) becomes a page the host opens in
        /// a tab; a sealed visual gets nothing.
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: ::std::os::raw::c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            if user_gesture != 0 {
                self.state.request_window(self.generation, target_url);
            }
            1
        }

        fn on_after_created(&self, _browser: Option<&mut Browser>) {
            self.global.live_browsers.fetch_add(1, Ordering::SeqCst);
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.global.live_browsers.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// The developer tools' own browser: only counted, so quitting waits for it.
pub(super) fn dev_tools(global: Arc<Global>) -> Client {
    DevToolsClient::new(DevToolsLifeSpan::new(global))
}

wrap_client! {
    struct DevToolsClient { life_span: LifeSpanHandler }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }
    }
}

wrap_life_span_handler! {
    struct DevToolsLifeSpan { global: Arc<Global> }

    impl LifeSpanHandler {
        fn on_after_created(&self, _browser: Option<&mut Browser>) {
            self.global.live_browsers.fetch_add(1, Ordering::SeqCst);
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.global.live_browsers.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

wrap_request_handler! {
    struct ViewRequests {
        page: Arc<PageDoc>,
        state: Arc<ViewState>,
        generation: u64,
    }

    impl RequestHandler {
        /// No navigation away from the page (links, `location = …`, forms),
        /// in the main frame or any subframe.
        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: ::std::os::raw::c_int,
            _is_redirect: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            if self.page.external {
                let blocked = !external_url(&url);
                if blocked && _frame.is_some_and(|frame| frame.is_main() != 0) {
                    self.state.navigation(self.generation, |state| { state.loading = false; state.error = Some("This tab can navigate only to http or https websites. Check the destination address.".into()); });
                }
                blocked as i32
            } else { (without_fragment(&url) != self.page.url) as i32 }
        }

        /// A link that asks for another tab (middle-click, modified click).
        fn on_open_urlfrom_tab(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            target_url: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            user_gesture: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            if user_gesture != 0 {
                self.state.request_window(self.generation, target_url);
            }
            1
        }

        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            Some(PageRequests::new(self.page.clone()))
        }
    }
}

// ---------------------------------------------------------------------------
// IO thread: every request the page makes. Serve the document, refuse the rest.

wrap_resource_request_handler! {
    struct PageRequests {
        page: Arc<PageDoc>,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            let local = url.starts_with("data:") || url.starts_with("blob:");
            if self.page.external {
                return if local || external_url(&url) { ReturnValue::CONTINUE } else { ReturnValue::CANCEL };
            }
            if local || without_fragment(&url) == self.page.url || font_of(&url).is_some() {
                ReturnValue::CONTINUE
            } else {
                ReturnValue::CANCEL
            }
        }

        fn resource_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            if self.page.external { return None; }
            if let Some(font) = font_of(&url) {
                return Some(PageResource::new(Arc::from(font), "font/ttf", Arc::new(Mutex::new(0))));
            }
            if without_fragment(&url) != self.page.url {
                return None;
            }
            let bytes: Arc<[u8]> = self.page.document().into_bytes().into();
            Some(PageResource::new(bytes, "text/html", Arc::new(Mutex::new(0))))
        }
    }
}

wrap_resource_handler! {
    struct PageResource {
        bytes: Arc<[u8]>,
        mime: &'static str,
        offset: Arc<Mutex<usize>>,
    }

    impl ResourceHandler {
        fn open(
            &self,
            _request: Option<&mut Request>,
            handle_request: Option<&mut ::std::os::raw::c_int>,
            _callback: Option<&mut Callback>,
        ) -> ::std::os::raw::c_int {
            if let Some(handle_request) = handle_request {
                *handle_request = 1;
            }
            1
        }

        fn response_headers(
            &self,
            response: Option<&mut Response>,
            response_length: Option<&mut i64>,
            _redirect_url: Option<&mut CefString>,
        ) {
            if let Some(response) = response {
                response.set_status(200);
                response.set_status_text(Some(&"OK".into()));
                response.set_mime_type(Some(&self.mime.into()));
                if self.mime == "text/html" {
                    response.set_charset(Some(&"utf-8".into()));
                    response.set_header_by_name(
                        Some(&"Content-Security-Policy".into()),
                        Some(&document::CSP.into()),
                        1,
                    );
                    response.set_header_by_name(Some(&"Cache-Control".into()), Some(&"no-store".into()), 1);
                }
            }
            if let Some(length) = response_length {
                *length = self.bytes.len() as i64;
            }
        }

        fn read(
            &self,
            data_out: *mut u8,
            bytes_to_read: ::std::os::raw::c_int,
            bytes_read: Option<&mut ::std::os::raw::c_int>,
            _callback: Option<&mut ResourceReadCallback>,
        ) -> ::std::os::raw::c_int {
            let mut offset = self.offset.lock().unwrap();
            let rest = &self.bytes[*offset..];
            let n = rest.len().min(bytes_to_read.max(0) as usize);
            if n > 0 {
                // SAFETY: CEF provides `bytes_to_read` writable bytes at `data_out`.
                unsafe { std::ptr::copy_nonoverlapping(rest.as_ptr(), data_out, n) };
            }
            *offset += n;
            if let Some(bytes_read) = bytes_read {
                *bytes_read = n as i32;
            }
            (n > 0) as i32
        }

        fn cancel(&self) {}
    }
}

// ---------------------------------------------------------------------------
// Native UI the page must not summon off-screen.

wrap_context_menu_handler! {
    struct PageContextMenu { state: Arc<ViewState>, generation: u64 }

    impl ContextMenuHandler {
        /// Chromium's own menu never shows off-screen. A website page reports
        /// what was clicked so the host can offer its own actions.
        fn on_before_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            model: Option<&mut MenuModel>,
        ) {
            if let Some(model) = model {
                model.clear();
            }
            if let Some(params) = params {
                let text = |value: CefStringUserfree| {
                    Some(CefString::from(&value).to_string()).filter(|text| !text.is_empty())
                };
                let context = PageContext {
                    link: text(params.unfiltered_link_url()).filter(|link| external_url(link)),
                    selection: text(params.selection_text()),
                };
                self.state.page_context(self.generation, context);
            }
        }
    }
}

wrap_load_handler! {
    struct ViewLoad { state: Arc<ViewState>, generation: u64 }
    impl LoadHandler {
        fn on_loading_state_change(&self, _browser: Option<&mut Browser>, is_loading: ::std::os::raw::c_int, can_go_back: ::std::os::raw::c_int, can_go_forward: ::std::os::raw::c_int) {
            self.state.navigation(self.generation, |state| {
                state.loading = is_loading != 0;
                state.can_back = can_go_back != 0;
                state.can_forward = can_go_forward != 0;
            });
        }
        fn on_load_start(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _transition_type: TransitionType) {
            if frame.is_some_and(|frame| frame.is_main() != 0) {
                if self.state.is_current(self.generation) { self.state.clear_popup(); }
                self.state.navigation(self.generation, |state| {
                    state.document_generation = state.document_generation.saturating_add(1);
                    state.loading = true;
                    state.error = None;
                    state.found = None;
                    state.dirty = super::super::BrowserDirty::Unknown;
                });
            }
        }
        fn on_load_end(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, http_status_code: ::std::os::raw::c_int) {
            if frame.is_some_and(|frame| frame.is_main() != 0) && http_status_code >= 400 {
                self.state.navigation(self.generation, |state| state.error = Some(format!("Website returned HTTP {http_status_code}. Reload or check the address.")));
            }
        }
        fn on_load_error(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, error_code: Errorcode, error_text: Option<&CefString>, failed_url: Option<&CefString>) {
            if !frame.is_some_and(|frame| frame.is_main() != 0) || error_code == Errorcode::ABORTED { return; }
            self.state.navigation(self.generation, |state| {
                state.loading = false;
                state.error = Some(format!("Could not load {}: {}. Check the address and connection, then reload.", failed_url.map(|url| url.to_string()).unwrap_or_else(|| state.url.clone()), error_text.map(|error| error.to_string()).unwrap_or_else(|| "navigation failed".into())));
            });
        }
    }
}

wrap_find_handler! {
    struct ViewFind { state: Arc<ViewState>, generation: u64 }
    impl FindHandler {
        fn on_find_result(&self, _browser: Option<&mut Browser>, identifier: ::std::os::raw::c_int, count: ::std::os::raw::c_int, _selection_rect: Option<&Rect>, active_match_ordinal: ::std::os::raw::c_int, final_update: ::std::os::raw::c_int) {
            #[cfg(feature = "browser-smoke")]
            crate::visual::smoke_trace::find(serde_json::json!({
                "answer": identifier, "count": count, "active": active_match_ordinal, "final": final_update != 0,
            }));
            #[cfg(not(feature = "browser-smoke"))]
            let _ = (identifier, final_update);
            // Chromium counts as it goes: -1 is a number it does not have yet.
            let (Ok(count), Ok(active)) = (count.try_into(), active_match_ordinal.try_into()) else { return };
            self.state.navigation(self.generation, |state| {
                state.found = Some(crate::visual::web::Found { count, active });
            });
        }
    }
}

wrap_jsdialog_handler! {
    struct PageDialogs { state: Arc<ViewState>, generation: u64 }

    impl JsdialogHandler {
        /// `alert`/`confirm`/`prompt`. A website's dialog is held for the host
        /// to show and answer; a sealed visual's is suppressed (as if dismissed).
        fn on_jsdialog(
            &self,
            _browser: Option<&mut Browser>,
            origin_url: Option<&CefString>,
            dialog_type: JsdialogType,
            message_text: Option<&CefString>,
            default_prompt_text: Option<&CefString>,
            callback: Option<&mut JsdialogCallback>,
            suppress_message: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let (true, Some(callback)) = (self.state.external, callback) else {
                if let Some(suppress_message) = suppress_message {
                    *suppress_message = 1;
                }
                return 0;
            };
            let text = |value: Option<&CefString>| value.map(ToString::to_string).unwrap_or_default();
            let request = DialogRequest {
                origin: dialog_origin(&text(origin_url)),
                kind: if dialog_type == JsdialogType::PROMPT {
                    DialogKind::Prompt { default: text(default_prompt_text) }
                } else if dialog_type == JsdialogType::CONFIRM {
                    DialogKind::Confirm
                } else {
                    DialogKind::Alert
                },
                message: text(message_text),
            };
            self.state.hold_dialog(self.generation, request, callback.clone());
            1
        }

        fn on_before_unload_dialog(
            &self,
            _browser: Option<&mut Browser>,
            _message_text: Option<&CefString>,
            _is_reload: ::std::os::raw::c_int,
            callback: Option<&mut JsdialogCallback>,
        ) -> ::std::os::raw::c_int {
            if let Some(callback) = callback {
                callback.cont((!self.state.external) as i32, None);
                if self.state.external {
                    self.state.navigation(self.generation, |state| { state.dirty = super::super::BrowserDirty::Dirty; state.loading = false; state.error = Some("This page has unfinished work and prevented navigation. Save or discard changes on the page before leaving.".into()); });
                }
            }
            1
        }

        /// The page navigated or closed under its dialog.
        fn on_reset_dialog_state(&self, _browser: Option<&mut Browser>) {
            self.state.drop_dialog(self.generation);
        }
    }
}

/// `https://site.example` for the page that raised a dialog: the site, never
/// its path or query.
fn dialog_origin(url: &str) -> String {
    url::Url::parse(url)
        .map(|url| url.origin().ascii_serialization())
        .ok()
        .filter(|origin| origin != "null")
        .unwrap_or_else(|| url.to_owned())
}

/// The bundled font a request names: `ferrite-view://page/font/…`.
fn font_of(url: &str) -> Option<&'static [u8]> {
    let path = without_fragment(url)
        .strip_prefix(SCHEME)?
        .strip_prefix("://page")?;
    document::font(path)
}

fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

/// Website pages have no access to Ferrite schemes, local files or arbitrary
/// application protocols. CEF's default network loader handles only web URLs.
pub(super) fn external_url(url: &str) -> bool {
    ferrite_core::browser::validate_url(url).is_ok()
}

#[cfg(test)]
mod tests {
    use super::dialog_origin;

    #[test]
    fn a_dialog_names_the_site_never_its_path() {
        assert_eq!(
            dialog_origin("https://site.example:8443/a/b?q=1#x"),
            "https://site.example:8443"
        );
        assert_eq!(dialog_origin("http://localhost:5173/start"), "http://localhost:5173");
    }

    #[test]
    fn an_opaque_origin_falls_back_to_the_url() {
        assert_eq!(dialog_origin("data:text/html,hi"), "data:text/html,hi");
        assert_eq!(dialog_origin("not a url"), "not a url");
    }
}

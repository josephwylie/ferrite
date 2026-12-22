//! What the Browser's own keys, its row's buttons and its page's menu do,
//! each the same act (`run_browser_verb`). The keys are the Browser's
//! while it holds the keyboard (`keymap::BROWSER_SURFACE`).
use super::*;
use crate::cockpit::context_menu::MenuVerb;
use ferrite_pane::find;
use ferrite_pane::visual::web::Zoom;
use ferrite_ui::components::bound_chord_in;
use ferrite_ui::keymap::{BROWSER_BODY, BROWSER_SURFACE};
use ferrite_ui::menu;

gpui::actions!(
    browser,
    [
        Back,
        Forward,
        Reload,
        FocusAddress,
        NewTab,
        CloseTab,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        DevTools,
        NextControl,
        PreviousControl
    ]
);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::cockpit) enum PageVerb {
    OpenLink,
    CopyLink,
    CopySelection,
    Back,
    Forward,
    Reload,
    Address,
    NewTab,
    CloseTab,
    Find,
    Zoom(Zoom),
    DevTools,
    CopyAddress,
    OpenExternal,
}

impl PageVerb {
    /// The key it is bound to, as a menu or a tooltip shows it.
    pub(super) fn chord(self) -> Option<String> {
        let action = match self {
            PageVerb::Back => "browser::Back",
            PageVerb::Forward => "browser::Forward",
            PageVerb::Reload => "browser::Reload",
            PageVerb::NewTab => "browser::NewTab",
            PageVerb::CloseTab => "browser::CloseTab",
            PageVerb::Find => "find::Open",
            PageVerb::Zoom(Zoom::In) => "browser::ZoomIn",
            PageVerb::Zoom(Zoom::Out) => "browser::ZoomOut",
            PageVerb::Zoom(Zoom::Reset) => "browser::ZoomReset",
            PageVerb::DevTools => "browser::DevTools",
            _ => return None,
        };
        bound_chord_in(action, Some(BROWSER_SURFACE))
    }
}

impl CockpitView {
    /// `body`, `thread`'s Browser, with the Browser's keys.
    pub(super) fn browser_keys(&self, body: Div, thread: ThreadKey, cx: &mut Context<Self>) -> Div {
        let body = body.key_context(BROWSER_BODY);
        let body = on::<Back>(body, thread, PageVerb::Back, cx);
        let body = on::<Forward>(body, thread, PageVerb::Forward, cx);
        let body = on::<Reload>(body, thread, PageVerb::Reload, cx);
        let body = on::<FocusAddress>(body, thread, PageVerb::Address, cx);
        let body = on::<NewTab>(body, thread, PageVerb::NewTab, cx);
        let body = on::<ZoomIn>(body, thread, PageVerb::Zoom(Zoom::In), cx);
        let body = on::<ZoomOut>(body, thread, PageVerb::Zoom(Zoom::Out), cx);
        let body = on::<ZoomReset>(body, thread, PageVerb::Zoom(Zoom::Reset), cx);
        let body = on::<DevTools>(body, thread, PageVerb::DevTools, cx);
        let body = on::<find::Open>(body, thread, PageVerb::Find, cx);
        body.on_action(cx.listener(move |this, _: &NextControl, window, cx| {
            this.step_browser_control(thread, Window::focus_next, window, cx)
        }))
        .on_action(cx.listener(move |this, _: &PreviousControl, window, cx| {
            this.step_browser_control(thread, Window::focus_prev, window, cx)
        }))
        .on_action(cx.listener(move |this, _: &CloseTab, window, cx| {
            this.close_browser_tab(thread, window, cx)
        }))
        .on_action(cx.listener(move |this, _: &find::Next, window, cx| {
            this.step_browser_find(thread, true, window, cx)
        }))
        .on_action(cx.listener(move |this, _: &find::Previous, window, cx| {
            this.step_browser_find(thread, false, window, cx)
        }))
        .on_action(cx.listener(move |this, _: &find::Close, _, cx| {
            this.browsers
                .chrome
                .update(cx, |chrome, cx| chrome.close_find(thread, cx));
        }))
    }

    /// The page's menu: a right-click on it opens it there, and the row's
    /// `⋯` under itself.
    pub(in crate::cockpit) fn browser_page_rows(
        &self,
        thread: ThreadKey,
        cx: &gpui::App,
    ) -> Vec<Option<(menu::Item, MenuVerb)>> {
        let Some(browser) = self.browsers.threads.get(&thread) else {
            return Vec::new();
        };
        let tab = browser.shown_tab(self.browsers.chrome.read(cx).new_tab(thread));
        let context = browser.context.as_ref();
        let row = |label: &str, verb: PageVerb, enabled: bool| {
            let item = menu::Item::new(label)
                .shortcut(verb.chord().unwrap_or_default())
                .disabled(!enabled);
            Some((item, MenuVerb::Browser(verb)))
        };
        let link = context.is_some_and(|context| context.link.is_some());
        let selection = context.is_some_and(|context| context.selection.is_some());
        let mut rows = Vec::new();
        if link {
            rows.push(row("Open link in new tab", PageVerb::OpenLink, true));
            rows.push(row("Copy link address", PageVerb::CopyLink, true));
            rows.push(None);
        }
        if selection {
            rows.push(row("Copy", PageVerb::CopySelection, true));
            rows.push(None);
        }
        rows.push(row(
            "Back",
            PageVerb::Back,
            tab.is_some_and(|tab| tab.can_back),
        ));
        rows.push(row(
            "Forward",
            PageVerb::Forward,
            tab.is_some_and(|tab| tab.can_forward),
        ));
        rows.push(row("Reload", PageVerb::Reload, tab.is_some()));
        rows.push(None);
        let live = browser
            .shown_page(self.browsers.chrome.read(cx).new_tab(thread))
            .is_some();
        rows.push(row("Find", PageVerb::Find, live));
        rows.push(row("Zoom in", PageVerb::Zoom(Zoom::In), live));
        rows.push(row("Zoom out", PageVerb::Zoom(Zoom::Out), live));
        rows.push(row("Reset zoom", PageVerb::Zoom(Zoom::Reset), live));
        rows.push(None);
        rows.push(row("New tab", PageVerb::NewTab, true));
        rows.push(row("Close tab", PageVerb::CloseTab, tab.is_some()));
        rows.push(None);
        rows.push(row(
            "Copy page address",
            PageVerb::CopyAddress,
            tab.is_some(),
        ));
        rows.push(row(
            "Open in system browser",
            PageVerb::OpenExternal,
            tab.is_some(),
        ));
        rows.push(row("Developer tools", PageVerb::DevTools, live));
        rows
    }

    pub(in crate::cockpit) fn run_browser_verb(
        &mut self,
        thread: ThreadKey,
        verb: PageVerb,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_tab = self.browsers.chrome.read(cx).new_tab(thread);
        let Some(browser) = self.browsers.threads.get(&thread) else {
            return;
        };
        let tab = browser.shown_tab(new_tab);
        let address = tab.map(|tab| tab.url.clone());
        let context = browser.context.clone().unwrap_or_default();
        let act = match verb {
            PageVerb::Back => tab.filter(|tab| tab.can_back).map(|tab| Action::Back {
                document: tab.document(),
            }),
            PageVerb::Forward => tab
                .filter(|tab| tab.can_forward)
                .map(|tab| Action::Forward {
                    document: tab.document(),
                }),
            PageVerb::Reload => tab.map(|tab| Action::Reload {
                document: tab.document(),
            }),
            PageVerb::CloseTab => tab.map(|tab| Action::Close { tab: tab.id }),
            PageVerb::OpenLink => context.link.clone().map(|url| Action::Open { url }),
            _ => None,
        };
        if let Some(action) = act {
            self.browser_action(thread, action, cx);
        }
        match verb {
            PageVerb::Back | PageVerb::Forward | PageVerb::Reload | PageVerb::CloseTab => {
                self.focus_browser(thread, window, cx)
            }
            PageVerb::OpenLink => {}
            PageVerb::CopyLink => copy(context.link, cx),
            PageVerb::CopySelection => copy(context.selection, cx),
            PageVerb::CopyAddress => copy(address, cx),
            PageVerb::Address => self
                .browsers
                .chrome
                .update(cx, |chrome, cx| chrome.focus_address(thread, window, cx)),
            PageVerb::NewTab => self
                .browsers
                .chrome
                .update(cx, |chrome, cx| chrome.begin_new_tab(thread, window, cx)),
            PageVerb::OpenExternal => {
                if let Some(url) = address {
                    cx.open_url(&url);
                }
            }
            PageVerb::Find => {
                if self.browser_page(thread, cx).is_some() {
                    self.browsers
                        .chrome
                        .update(cx, |chrome, cx| chrome.open_find(thread, window, cx));
                }
            }
            PageVerb::Zoom(zoom) => self.act_on_page(thread, Input::Zoom(zoom), cx),
            PageVerb::DevTools => self.act_on_page(thread, Input::DevTools, cx),
        }
    }

    /// ⌘W: the page shown, else the new tab being entered, else, with
    /// nothing left in it, the Browser itself.
    fn close_browser_tab(
        &mut self,
        thread: ThreadKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = self.browsers.threads.get(&thread) else {
            return;
        };
        if browser.state.tabs.is_empty() {
            self.close_surface(thread, &super::surfaces::SurfaceId::Browser, cx);
        } else if !self
            .browsers
            .chrome
            .update(cx, |chrome, cx| chrome.cancel_new_tab(thread, cx))
        {
            self.run_browser_verb(thread, PageVerb::CloseTab, window, cx);
        }
    }

    /// ⇥ and ⇧⇥: to the Browser's next control, or past its last to the
    /// page. With no page, the address is next; F6 leaves the Browser.
    fn step_browser_control(
        &mut self,
        thread: ThreadKey,
        step: fn(&mut Window, &mut gpui::App),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        step(window, cx);
        let inside = window
            .context_stack()
            .iter()
            .any(|context| context.contains(BROWSER_BODY));
        if !inside {
            self.focus_browser(thread, window, cx);
        }
    }

    fn step_browser_find(
        &mut self,
        thread: ThreadKey,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stepped = self
            .browsers
            .chrome
            .update(cx, |chrome, cx| chrome.find_in_page(thread, forward, cx));
        if !stepped {
            self.run_browser_verb(thread, PageVerb::Find, window, cx);
        }
    }

    /// The live page `thread`'s Browser shows, while the operator may act
    /// on it: an annotation has it to itself.
    fn browser_page(&self, thread: ThreadKey, cx: &gpui::App) -> Option<&Page> {
        let browser = self.browsers.threads.get(&thread)?;
        if browser.annotation.is_some() || self.browsers.review.read(cx).open(thread) {
            return None;
        }
        browser.shown_page(self.browsers.chrome.read(cx).new_tab(thread))
    }

    /// `input` goes the way of every key and click on the page, so an
    /// agent at work on it pauses and reads it again.
    pub(super) fn act_on_page(&mut self, thread: ThreadKey, input: Input, cx: &mut Context<Self>) {
        if let Some(web) = self.browser_page(thread, cx).map(|page| page.web.clone()) {
            web.read(cx).act(input);
        }
    }

    /// Once a frame, before `thread`'s Browser draws: its chrome reads the
    /// page it stands over, and the keyboard is kept in it.
    pub(in crate::cockpit) fn tend_browser(
        &mut self,
        thread: ThreadKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = self.browsers.threads.get(&thread) else {
            return;
        };
        let shown = browser
            .shown_page(self.browsers.chrome.read(cx).new_tab(thread))
            .map(|page| {
                let state = page.native.state();
                chrome::ShownPage {
                    document: (page.document.get().tab, state.document_generation),
                    zoom: page.native.zoom(),
                    found: state.found,
                }
            });
        self.browsers.chrome.update(cx, |chrome, cx| {
            chrome.stand_over(thread, shown, window, cx)
        });
        let popup = self.popup_up();
        let Some(browser) = self.browsers.threads.get_mut(&thread) else {
            return;
        };
        if browser.keyboard.tend(&self.focus, popup, window, cx) {
            self.focus_browser(thread, window, cx);
        } else {
            self.settle_browser_keyboard(thread, window, cx);
        }
    }

    /// The keyboard goes to `thread`'s Browser: to its page, once what was
    /// asked of the pages is answered, or to its address where none is.
    pub(super) fn focus_browser(
        &mut self,
        thread: ThreadKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(browser) = self.browsers.threads.get(&thread) {
            window.focus(&browser.keyboard.body, cx);
            self.settle_browser_keyboard(thread, window, cx);
        }
    }

    /// On from the Browser's body, if the keyboard is there.
    fn settle_browser_keyboard(
        &mut self,
        thread: ThreadKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(browser) = self.browsers.threads.get(&thread) else {
            return;
        };
        if !browser.keyboard.body.is_focused(window) {
            return;
        }
        let new_tab = self.browsers.chrome.read(cx).new_tab(thread);
        match browser.rest(new_tab, self.browsers.review.read(cx).of(thread), cx) {
            Rest::Waits => {}
            Rest::At(focus) => window.focus(&focus, cx),
            Rest::Address => self
                .browsers
                .chrome
                .update(cx, |chrome, cx| chrome.focus_address(thread, window, cx)),
        }
    }

    /// The frame just drawn has nothing of what had the keyboard: it stays
    /// in the Browser on screen, if it was in there.
    pub(in crate::cockpit) fn keep_keyboard_in_browser(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.panel_thread(cx).filter(|thread| {
            self.active_surface(*thread) == Some(super::surfaces::SurfaceId::Browser)
                && self
                    .browsers
                    .threads
                    .get(thread)
                    .is_some_and(|browser| browser.keyboard.held())
        });
        if let Some(thread) = shown {
            self.focus_browser(thread, window, cx);
        }
    }
}

fn on<A: gpui::Action>(
    body: Div,
    thread: ThreadKey,
    verb: PageVerb,
    cx: &mut Context<CockpitView>,
) -> Div {
    body.on_action(
        cx.listener(move |this, _: &A, window, cx| this.run_browser_verb(thread, verb, window, cx)),
    )
}

fn copy(text: Option<String>, cx: &mut Context<CockpitView>) {
    if let Some(text) = text {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }
}

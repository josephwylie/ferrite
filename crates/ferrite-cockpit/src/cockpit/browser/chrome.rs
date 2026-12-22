//! The Browser's chrome (ADR 0041): the tab strip and the address row
//! above the page and the find bar over it, and the address field each
//! Thread's Browser keeps, with whether a new tab is being entered. It has
//! no render of its own: the root has it draw the strip and the row
//! (`browser_body`), handing it the Thread's tabs and what its page allows
//! with `browser_chrome_inputs`. What a press asks of the pages it says as
//! a `BrowserChromeEvent`. The pages, the Server's answers and the engine
//! are the root's.
use super::*;
use crate::cockpit::context_menu::MenuTarget;
use crate::cockpit::menu_button::{Door, Edge};
use ferrite_pane::find::{Find, Query};
use ferrite_pane::visual::web::{Found, Zoom};
use ferrite_ui::surface_head::surface_head;

/// What the address field acts on when submitted. A new tab acts on no
/// existing page, so while one is pending no page's controls apply.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    Page,
    NewTab,
}

/// One Thread's chrome.
struct Chrome {
    address: Entity<Composer>,
    /// The page address the field last took from the service. An edit is any
    /// text that differs from it, and survives the page's own navigation.
    address_shown: Option<(TabId, String)>,
    entry: Entry,
    /// The live page under it, as of the last frame (`stand_over`).
    page: Option<ShownPage>,
    /// What had the keyboard when it was sent to a page, which may be still
    /// to come: the page takes it unless it has moved since.
    entering: Option<gpui::FocusHandle>,
    /// The tab on screen when it asked for another: not the page to enter.
    leaving: Option<TabId>,
    /// The operator opened the Browser: its address takes the keyboard if
    /// there turns out to be no page.
    opened: bool,
    find: Option<Find>,
    /// What the find bar last asked of the page.
    sought: Query,
}

/// What the chrome reads of the live page it stands over.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct ShownPage {
    /// Its tab and the document in it.
    pub(super) document: (TabId, u64),
    pub(super) zoom: u16,
    pub(super) found: Option<Found>,
}

/// The chrome of every Thread's Browser.
#[derive(Default)]
pub(in crate::cockpit) struct BrowserChromeView {
    threads: BTreeMap<ThreadKey, Chrome>,
}

/// What a press in the chrome asks of the window.
pub(in crate::cockpit) enum BrowserChromeEvent {
    /// A tab, Go or a tab's close: an action on the Thread's pages.
    Act(ThreadKey, Action),
    /// The annotate button: begin an annotation, or close the one open.
    Annotate { thread: ThreadKey, begin: bool },
    /// New tab: a capture under way stops, and what was asked before it
    /// lands without leaving it.
    NewTab(ThreadKey),
    /// Back, Forward, Reload or the zoom's reset.
    Verb(ThreadKey, PageVerb),
    /// The find bar's line changed, or it steps.
    Page(ThreadKey, Input),
    /// The `⋯`: the page's menu.
    Menu(ThreadKey),
}

impl EventEmitter<BrowserChromeEvent> for BrowserChromeView {}

/// What the chrome draws of one Thread's Browser.
pub(in crate::cockpit) struct BrowserChromeInputs {
    tabs: Vec<Tab>,
    active: Option<TabId>,
    /// A live page stands for the active tab.
    realized: bool,
    annotating: bool,
    more: ferrite_ui::components::MenuDoor,
}

/// The chrome as drawn: the strip, while there is a choice of tabs, and the
/// address row.
pub(in crate::cockpit) struct ChromeParts {
    pub(super) strip: Option<AnyElement>,
    pub(super) toolbar: AnyElement,
}

impl BrowserChromeView {
    /// `thread`'s chrome, made the first time its Browser is.
    pub(super) fn make(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.threads.entry(thread).or_insert_with(|| Chrome {
            address: cx.new(|cx| {
                let mut field = Composer::new(cx);
                field.set_role(Role::Field(Some("BrowserAddress")), cx);
                field.set_visible_row_limit(1, cx);
                field
            }),
            address_shown: None,
            entry: Entry::Page,
            page: None,
            entering: None,
            leaving: None,
            opened: false,
            find: None,
            sought: Query::default(),
        });
    }

    /// Every Thread `keep` refuses takes its chrome with it.
    pub(in crate::cockpit) fn retain_threads(&mut self, keep: impl Fn(ThreadKey) -> bool) {
        self.threads.retain(|key, _| keep(*key));
    }

    #[cfg(test)]
    pub(in crate::cockpit) fn held_for_test(&self, thread: ThreadKey) -> usize {
        self.threads.keys().filter(|key| **key == thread).count()
    }

    #[cfg(test)]
    pub(in crate::cockpit) fn address_for_test(&self, thread: ThreadKey, cx: &gpui::App) -> String {
        self.threads[&thread].address.read(cx).text().to_string()
    }

    #[cfg(test)]
    pub(in crate::cockpit) fn caret_for_test(&self, thread: ThreadKey, cx: &gpui::App) -> usize {
        self.threads[&thread].address.read(cx).cursor()
    }

    /// A new tab is being entered: no page's controls apply.
    pub(super) fn new_tab(&self, thread: ThreadKey) -> bool {
        self.threads
            .get(&thread)
            .is_some_and(|chrome| chrome.entry == Entry::NewTab)
    }

    /// The Server took an action: the field acts on the page again
    /// (`follow`).
    pub(super) fn landed(&mut self, thread: ThreadKey) {
        if let Some(chrome) = self.threads.get_mut(&thread) {
            chrome.entry = Entry::Page;
        }
    }

    /// The active tab, `page`, shows its URL: the field takes it, unless it
    /// holds an edit of this tab's address or a new tab is being entered.
    /// With no page left, the field lets go of the last one's address.
    pub(super) fn follow(&mut self, thread: ThreadKey, page: Option<(TabId, &str)>, cx: &mut Context<Self>) {
        let Some(chrome) = self.threads.get_mut(&thread) else {
            return;
        };
        if chrome.entry != Entry::Page {
            return;
        }
        let Some((tab, url)) = page else {
            if chrome.address_shown.take().is_some() {
                chrome
                    .address
                    .update(cx, |field, cx| field.set(String::new(), cx));
            }
            return;
        };
        let shown = (tab, url.to_owned());
        if chrome.address_shown.as_ref() == Some(&shown) {
            return;
        }
        let edited = chrome
            .address_shown
            .as_ref()
            .is_some_and(|(id, url)| *id == tab && chrome.address.read(cx).text() != url);
        if !edited {
            chrome
                .address
                .update(cx, |field, cx| field.set(shown.1.clone(), cx));
        }
        chrome.address_shown = Some(shown);
    }

    /// New tab: the field empties and takes the keyboard, and what it
    /// sends opens a tab of its own.
    pub(super) fn begin_new_tab(&mut self, thread: ThreadKey, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(BrowserChromeEvent::NewTab(thread));
        if let Some(chrome) = self.threads.get_mut(&thread) {
            chrome.entry = Entry::NewTab;
            chrome
                .address
                .update(cx, |field, cx| field.set(String::new(), cx));
            let focus = chrome.address.read(cx).focus_target(window, cx);
            window.focus(&focus, cx);
            cx.notify();
        }
    }

    /// The address takes the keyboard, its text selected so typing replaces
    /// it.
    pub(super) fn focus_address(&mut self, thread: ThreadKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chrome) = self.threads.get_mut(&thread) else {
            return;
        };
        chrome.entering = None;
        let focus = chrome.address.read(cx).focus_target(window, cx);
        window.focus(&focus, cx);
        chrome.address.update(cx, |field, cx| {
            field.select_all(&ferrite_pane::composer::SelectAll, window, cx)
        });
    }

    pub(super) fn opened(&mut self, thread: ThreadKey) {
        if let Some(chrome) = self.threads.get_mut(&thread) {
            chrome.opened = true;
        }
    }

    /// The Server said what the Browser holds, `empty` nothing.
    pub(super) fn heard(&mut self, thread: ThreadKey, empty: bool, window: &mut Window, cx: &mut Context<Self>) {
        let opened = self.threads.get_mut(&thread).is_some_and(|chrome| std::mem::take(&mut chrome.opened));
        if opened && empty {
            self.focus_address(thread, window, cx);
        }
    }

    /// The live page this frame draws under the chrome. A find ends with
    /// the document it was in. Whether the page takes the keyboard now.
    pub(super) fn stand_over(
        &mut self,
        thread: ThreadKey,
        page: Option<ShownPage>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(chrome) = self.threads.get_mut(&thread) else {
            return false;
        };
        let in_address = chrome.address.read(cx).focus_target(window, cx).contains_focused(window, cx);
        if !in_address {
            chrome.address.update(cx, |field, cx| field.rest(cx));
        }
        let before = std::mem::replace(&mut chrome.page, page);
        let mut enter = false;
        if before.map(|page| page.document) != page.map(|page| page.document) {
            enter = chrome.find.take().is_some_and(|find| find.holds_focus(window, cx));
        } else if let (Some(find), Some(found)) = (&mut chrome.find, page.and_then(|page| page.found)) {
            find.tell(found.count as usize, found.active as usize, cx);
        }
        if chrome.entering.is_some() {
            if chrome.entering != window.focused(cx) {
                chrome.entering = None;
            } else if page.is_some_and(|page| Some(page.document.0) != chrome.leaving) && chrome.entry == Entry::Page {
                chrome.entering = None;
                enter = true;
            }
        }
        enter
    }

    pub(super) fn open_find(&mut self, thread: ThreadKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chrome) = self.threads.get_mut(&thread) else {
            return;
        };
        if chrome.find.is_none() {
            chrome.sought = Query::default();
        }
        chrome
            .find
            .get_or_insert_with(|| Find::new(cx, move |this: &mut Self, cx| this.find_edited(thread, cx)))
            .focus(window, cx);
        cx.notify();
    }

    /// The bar's line tells of a moved caret too, and the page takes the
    /// text it already has for a step.
    fn find_edited(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let changed = self.threads.get(&thread).is_some_and(|chrome| {
            let asked = chrome.find.as_ref().map(|find| find.asked(cx));
            asked.is_some_and(|asked| asked != chrome.sought)
        });
        if changed {
            self.find_in_page(thread, true, cx);
        }
    }

    /// Find the bar's line in the page, or its next (or previous) one. False
    /// while no bar is open.
    pub(super) fn find_in_page(&mut self, thread: ThreadKey, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(chrome) = self.threads.get_mut(&thread) else {
            return false;
        };
        let Some(find) = chrome.find.as_mut() else {
            return false;
        };
        let query = find.asked(cx);
        chrome.sought = query.clone();
        if query.needle.is_empty() {
            find.tell(0, 0, cx);
        }
        cx.emit(BrowserChromeEvent::Page(
            thread,
            Input::Find {
                text: query.needle.to_string(),
                match_case: query.case_sensitive,
                forward,
            },
        ));
        true
    }

    pub(super) fn close_find(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let bar = self.threads.get_mut(&thread).and_then(|chrome| chrome.find.take());
        if bar.is_some() {
            let none = Input::Find {
                text: String::new(),
                match_case: false,
                forward: true,
            };
            cx.emit(BrowserChromeEvent::Page(thread, none));
            cx.notify();
        }
    }

    pub(super) fn find_bar(&self, thread: ThreadKey, cx: &gpui::App) -> Option<Div> {
        Some(self.threads.get(&thread)?.find.as_ref()?.bar(cx))
    }

    /// Leave a pending new tab. False when none is.
    pub(super) fn cancel_new_tab(&mut self, thread: ThreadKey, cx: &mut Context<Self>) -> bool {
        self.new_tab(thread) && self.cancel_address(thread, None, cx)
    }

    /// Leave a pending new tab, or put back what an edit replaced of the
    /// active page's address, `active`. False when the address held nothing
    /// to cancel.
    fn cancel_address(&mut self, thread: ThreadKey, active: Option<&str>, cx: &mut Context<Self>) -> bool {
        let Some(chrome) = self.threads.get_mut(&thread) else {
            return false;
        };
        let edited = active.is_some_and(|url| chrome.address.read(cx).text() != url);
        if chrome.entry == Entry::Page && !edited {
            return false;
        }
        chrome.entry = Entry::Page;
        chrome.address_shown = None;
        cx.notify();
        true
    }

    /// `thread`'s tab strip and address row, the prototype's: the address
    /// a `ROW` high Geist Mono 12 line on `HOVER`, Annotate beside it, `S4`
    /// in from the Panel's sides over the page.
    pub(super) fn bar(
        &mut self,
        thread: ThreadKey,
        inputs: BrowserChromeInputs,
        cx: &mut Context<Self>,
    ) -> ChromeParts {
        use ferrite_ui::{
            components::{icon_button, icon_button_as, text_button, ButtonKind, IconSize, IconState, Tip as _},
            icons,
            theme::*,
        };
        // The root makes it with the Thread's Browser (`ensure_browser`).
        let chrome = &self.threads[&thread];
        let entry = chrome.entry;
        let BrowserChromeInputs {
            tabs,
            active,
            realized,
            annotating,
            more,
        } = inputs;
        let zoom = chrome.page.map(|page| page.zoom).filter(|zoom| *zoom != 100);
        let active_tab = tabs.iter().find(|tab| Some(tab.id) == active);
        let shown = active_tab.filter(|_| entry == Entry::Page);
        let strip = (tabs.len() > 1 || (entry == Entry::NewTab && !tabs.is_empty())).then(|| {
            let chips = tabs.iter().map(|tab| {
                let id = tab.id;
                let title = url::Url::parse(&tab.url)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .unwrap_or_else(|| tab.url.clone());
                div()
                    .id(("browser-tab", id.0))
                    .debug_selector(move || format!("browser-tab-{}", id.0))
                    .flex()
                    .items_center()
                    .min_w_0()
                    .flex_shrink_0()
                    .max_w(px(190.))
                    .rounded(px(R_CTL))
                    .text_size(px(T_MD))
                    .font_weight(W_LABEL)
                    .px(px(8.))
                    .py(px(4.))
                    .map(|tab| {
                        let key = format!("browser-tab-{}", id.0);
                        if Some(id) == active && entry == Entry::Page {
                            tab.hover_carried(key).text_color(rgb(TEXT))
                        } else {
                            tab.hover_raised(key)
                                .press_raised()
                                .text_color(rgb(TEXT_2))
                        }
                    })
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(title),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // Choosing a page leaves a new tab being entered at
                        // once, and what was typed for it: the field takes
                        // the page's address again. The Server's selection
                        // follows.
                        if let Some(chrome) = this.threads.get_mut(&thread) {
                            if chrome.entry == Entry::NewTab {
                                chrome.address_shown = None;
                            }
                            chrome.entry = Entry::Page;
                            cx.notify();
                        }
                        cx.emit(BrowserChromeEvent::Act(thread, Action::Select { tab: id }))
                    }))
                    .child(
                        icon_button(
                            format!("browser-close-tab-{}", id.0),
                            icons::CLOSE,
                            IconSize::Standard,
                            "Close tab",
                            cx,
                        )
                        .tip("Close tab")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(BrowserChromeEvent::Act(thread, Action::Close { tab: id }));
                        })),
                    )
            });
            div()
                .id("browser-tabs")
                .debug_selector(|| "browser-tabs".into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .px(px(S4))
                .pb(px(S2))
                .overflow_x_scroll()
                .children(chips.collect::<Vec<_>>())
                .when(entry == Entry::NewTab, |strip| {
                    strip
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(8.))
                                .py(px(4.))
                                .text_size(px(T_MD))
                                .font_weight(W_LABEL)
                                .text_color(rgb(TEXT))
                                .child("New tab"),
                        )
                        .child(
                            icon_button(
                                "browser-cancel-new-tab",
                                icons::CLOSE,
                                IconSize::Standard,
                                "Cancel new tab",
                                cx,
                            )
                            .tip("Cancel new tab")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cancel_address(thread, None, cx);
                            })),
                        )
                })
                .into_any_element()
        });
        let loading = shown.is_some_and(|tab| tab.loading);
        let annotatable = !loading && shown.is_some() && realized;
        let address_empty = chrome.address.read(cx).text().is_empty();
        let annotate_why = if annotatable || annotating {
            None
        } else if loading {
            Some("Available when the page finishes loading")
        } else {
            Some("Open a page to annotate it")
        };
        let annotate = match annotate_why {
            Some(why) => IconState::Disabled(Some(why.into())),
            None if annotating => IconState::Lit,
            None => IconState::Plain,
        };
        // What a press acts on is read as it lands: a new tab entered since
        // this frame acts on no page.
        let active_document = active_tab.map(Tab::document);
        let cancel_url = active_tab.map(|tab| tab.url.clone());
        let verb = |id: &'static str, glyph, label: &'static str, verb: PageVerb, live: bool, cx: &mut Context<Self>| {
            let state = if live { IconState::Plain } else { IconState::Disabled(None) };
            icon_button_as(id, glyph, IconSize::Standard, label, state, cx)
                .when(live, |button| button.tip_with_key(label, verb.chord()))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(BrowserChromeEvent::Verb(thread, verb))))
        };
        let (back, forward) = shown.map_or((false, false), |tab| (tab.can_back, tab.can_forward));
        let history = div()
            .flex()
            .flex_shrink_0()
            .gap(px(S1))
            .child(verb("browser-back", icons::ARROW_LEFT, "Back", PageVerb::Back, back, cx))
            .child(verb("browser-forward", icons::ARROW_RIGHT, "Forward", PageVerb::Forward, forward, cx))
            .child(verb("browser-reload", icons::REFRESH, "Reload", PageVerb::Reload, shown.is_some(), cx));
        let press_more = cx.entity().downgrade();
        let more = more.button(
            icon_button("browser-more", icons::ELLIPSIS, IconSize::Standard, "More page actions", cx),
            "More",
            move |_, cx| {
                let _ = press_more.update(cx, |_, cx| cx.emit(BrowserChromeEvent::Menu(thread)));
            },
        );
        let mut toolbar = surface_head("browser-toolbar").loading(loading).lead(history);
        if let Some(zoom) = zoom {
            toolbar = toolbar.action(
                text_button("browser-zoom", ButtonKind::Quiet, format!("{zoom}%"), false, cx)
                    .debug_selector(|| "browser-zoom".into())
                    .tip_with_key("Reset zoom", PageVerb::Zoom(Zoom::Reset).chord())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(BrowserChromeEvent::Verb(thread, PageVerb::Zoom(Zoom::Reset)))
                    })),
            );
        }
        let toolbar = toolbar
            .lead(
                div()
                    .debug_selector(|| "browser-address".into())
                    .relative()
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .h(px(ROW))
                    .px(px(S4))
                    .rounded(px(R_CTL))
                    .bg(HOVER)
                    .font_family(FONT_CODE)
                    .text_size(px(T_SM))
                    .text_color(rgb(TEXT_2))
                    .child(div().flex_1().min_w_0().child(chrome.address.clone()))
                    .when(address_empty, |field| {
                        field.child(
                            div()
                                .absolute()
                                .left(px(S4))
                                .text_color(rgb(TEXT_3))
                                .child("Search or enter address"),
                        )
                    })
                    .on_action(cx.listener(move |this, _: &Go, window, cx| {
                        this.go(thread, active_document, window, cx)
                    }))
                    .on_action(cx.listener(move |this, _: &CancelAddress, window, cx| {
                        if !this.cancel_address(thread, cancel_url.as_deref(), cx) && !this.enter_page(thread, window, cx) {
                            cx.propagate();
                        }
                    })),
            )
            .action(
                icon_button_as(
                    "browser-annotate",
                    icons::PEN_LINE,
                    IconSize::Standard,
                    "Annotate preview",
                    annotate,
                    cx,
                )
                .when(annotate_why.is_none(), |button| {
                    button.tip(if annotating {
                        "Cancel annotation (Esc)"
                    } else {
                        "Annotate preview"
                    })
                })
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(BrowserChromeEvent::Annotate {
                        thread,
                        begin: !annotating,
                    })
                })),
            )
            .action(more)
            .into_any_element();
        ChromeParts { strip, toolbar }
    }

    /// Go: the active page navigates to the field's address, or while a
    /// new tab is entered, or with no page, a tab opens on it.
    fn go(&mut self, thread: ThreadKey, active: Option<Document>, window: &Window, cx: &mut Context<Self>) {
        let Some(chrome) = self.threads.get_mut(&thread) else {
            return;
        };
        chrome.entering = window.focused(cx);
        chrome.leaving = None;
        let url = chrome.address.read(cx).text().trim().to_owned();
        cx.emit(BrowserChromeEvent::Act(
            thread,
            match active.filter(|_| chrome.entry == Entry::Page) {
                Some(document) => Action::Navigate { document, url },
                None => Action::Open { url },
            },
        ));
    }

    /// The keyboard goes to the page about to open in a tab of its own.
    fn enter_next_page(&mut self, thread: ThreadKey, window: &Window, cx: &gpui::App) {
        if let Some(chrome) = self.threads.get_mut(&thread) {
            chrome.entering = window.focused(cx);
            chrome.leaving = chrome.page.map(|page| page.document.0);
        }
    }

    /// Esc with nothing to undo leaves the address for its page. False
    /// where none is.
    fn enter_page(&mut self, thread: ThreadKey, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(chrome) = self.threads.get_mut(&thread).filter(|chrome| chrome.page.is_some()) else {
            return false;
        };
        chrome.entering = window.focused(cx);
        chrome.leaving = None;
        cx.notify();
        true
    }
}

impl CockpitView {
    /// What the chrome draws of `thread`'s Browser: its tabs, the active
    /// one, whether a live page stands for it, and whether an annotation or
    /// its review is open.
    pub(super) fn browser_chrome_inputs(&self, thread: ThreadKey, cx: &gpui::App) -> Option<BrowserChromeInputs> {
        let browser = self.browsers.threads.get(&thread)?;
        Some(BrowserChromeInputs {
            tabs: browser.state.tabs.clone(),
            active: browser.state.active,
            realized: browser
                .state
                .active
                .is_some_and(|tab| browser.pages.contains_key(&tab)),
            annotating: browser.annotation.is_some() || self.browsers.review.read(cx).open(thread),
            more: self.doors().door(MenuTarget::BrowserPage(thread)),
        })
    }

    /// A page picked from a list opens in its own tab, with the keyboard.
    pub(in crate::cockpit) fn open_listed_page(
        &mut self,
        thread: ThreadKey,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.browser_action(thread, Action::Open { url: url.to_owned() }, cx);
        self.browsers
            .chrome
            .update(cx, |chrome, cx| chrome.enter_next_page(thread, window, cx));
    }

    /// What a press in the chrome asked: an action on the pages, an
    /// annotation begun or closed, a new tab begun, the page's menu.
    pub(in crate::cockpit) fn on_browser_chrome_event(
        &mut self,
        _: &Entity<BrowserChromeView>,
        event: &BrowserChromeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            BrowserChromeEvent::Act(thread, action) => {
                self.browser_action(*thread, action.clone(), cx)
            }
            BrowserChromeEvent::Annotate { thread, begin: true } => {
                self.begin_browser_annotation(*thread, window, cx)
            }
            BrowserChromeEvent::Annotate { thread, begin: false } => {
                self.close_browser_annotation(*thread, cx)
            }
            BrowserChromeEvent::NewTab(thread) => {
                self.cancel_browser_capture(*thread, cx);
                if let Some(browser) = self.browsers.threads.get_mut(thread) {
                    browser.begin_new_tab();
                }
            }
            BrowserChromeEvent::Verb(thread, verb) => self.run_browser_verb(*thread, *verb, window, cx),
            BrowserChromeEvent::Page(thread, input) => self.act_on_page(*thread, input.clone(), cx),
            BrowserChromeEvent::Menu(thread) => {
                if let Some(browser) = self.browsers.threads.get_mut(thread) {
                    browser.context = None;
                }
                self.toggle_door(Door::new(MenuTarget::BrowserPage(*thread), Edge::Right), cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_browsers_chrome_keeps_two_machines_threads_apart(cx: &mut gpui::TestAppContext) {
        let here = ThreadKey::fixture(0, 1);
        let there = ThreadKey::fixture(1, 1);
        let chrome = cx.new(|_| BrowserChromeView::default());
        chrome.update(cx, |chrome, cx| {
            chrome.make(here, cx);
            chrome.make(there, cx);
            chrome.follow(here, Some((TabId(1), "http://here.test/")), cx);
            chrome.follow(there, Some((TabId(1), "http://there.test/")), cx);
            // As its New tab press does.
            chrome.threads.get_mut(&there).unwrap().entry = Entry::NewTab;
        });
        chrome.read_with(cx, |chrome, cx| {
            assert_eq!(chrome.address_for_test(here, cx), "http://here.test/");
            assert_eq!(chrome.address_for_test(there, cx), "http://there.test/");
            assert!(!chrome.new_tab(here) && chrome.new_tab(there));
        });
    }
}

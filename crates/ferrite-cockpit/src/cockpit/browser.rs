//! Window realization of the Server's Thread-owned browser tabs.
//! Native pages belong here, independently of whichever Preview is visible.
mod annotations;
mod chrome;
pub(super) use chrome::BrowserChromeView;
mod controls;
mod dialog;
mod keyboard;
use keyboard::{Keyboard, Rest};
mod live_annotation;
use live_annotation::LiveAnnotation;
pub(super) use dialog::BrowserDialogView;
use controls::ControlRequest;
pub(super) use controls::Controls;
mod manual;
mod recent;
mod review;
use review::Review;
pub(super) use review::BrowserReviewView;
mod start;
use start::OpenRecent;
pub(super) use start::BrowserStartView;
mod verbs;
pub(super) use verbs::PageVerb;

use super::*;
use ferrite_core::ThreadKey;
use ferrite_core::browser::{Action, Document, Lease, Owner, PageState, State, Tab, TabId};
use ferrite_client::cockpit::Ask;
use ferrite_pane::composer::{Composer, Role};
use ferrite_pane::visual::{
    element::WebView,
    engine::{Availability, Visuals},
    web::{
        BrowserState, BrowserView, BrowserViewport, DialogAnswer, DialogKind, DialogRequest,
        Input, PageContext,
    },
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

gpui::actions!(
    browser,
    [Go, CancelAnnotation, CancelAddress, AcceptDialog, DismissDialog]
);

/// Every Thread's Browser as the window keeps it: its pages and the
/// engine's lifetime, the provider's control of them, and the views that
/// keep its chrome, its page's dialog and an annotation's review.
pub(super) struct Browsers {
    pub(super) threads: Threads,
    events: Rc<RefCell<Vec<Event>>>,
    /// Threads whose browser asked to be shown, with their Panel's
    /// operator revision when it asked: an agent's page may reveal the
    /// Browser tab, not take the Panel from a tab chosen since.
    reveal: BTreeMap<ThreadKey, u64>,
    /// The revision stamped on each of this window's own Opens and Selects,
    /// oldest first, until the Server's echo of it arrives: the echo reveals
    /// with the stamp of its action, not of the frame it is read in, or it
    /// would outrank a tab the operator chose in between.
    sent: BTreeMap<ThreadKey, std::collections::VecDeque<u64>>,
    /// The provider's control of the pages and the live annotation's
    /// capture queue, which the pump runs.
    pub(super) controls: Controls,
    /// Each Thread's chrome: its address field and whether a new tab is
    /// being entered.
    pub(super) chrome: Entity<BrowserChromeView>,
    pub(super) dialog: Entity<BrowserDialogView>,
    pub(super) review: Entity<BrowserReviewView>,
    /// The recent pages, shown where no page is.
    pub(super) start: Entity<BrowserStartView>,
}

/// Every Thread's Browser, by Thread.
pub(super) type Threads = BTreeMap<ThreadKey, Browser>;

pub(super) struct Browser {
    keyboard: Keyboard,
    state: State,
    owner: Option<Owner>,
    pages: BTreeMap<TabId, Page>,
    error: Option<String>,
    /// The focus pump's: its dialog's card (`BrowserDialogView`) was in the
    /// last frame drawn, so it can take focus.
    dialog_drawn: Cell<bool>,
    /// `dialog_drawn` as of the last frame: only a dialog on screen holds
    /// the keyboard.
    dialog_on_screen: bool,
    /// The right-click the page reported, and where the pointer was. The
    /// menu is the popup slot's, so these stay the root's (ADR 0041, What
    /// does not get a view).
    context: Option<PageContext>,
    pointer: Rc<Cell<gpui::Point<gpui::Pixels>>>,
    failed: BTreeMap<TabId, Document>,
    annotation: Option<LiveAnnotation>,
    native_peers: Rc<RefCell<manual::Peers>>,
    /// This window's attach, while the Server has not answered it, and what
    /// waits for it to be the owner.
    attaching: Option<Attaching>,
    /// Every other ask of the Server on its way, oldest first (ADR 0041).
    waiting: Vec<Waiting>,
}

struct Attaching {
    ask: Ask<State>,
    then: Vec<Then>,
}

/// What runs once the Server answers this window's attach.
enum Then {
    /// Select the active tab, which realizes its page.
    SelectActive,
    /// The action pressed before the window owned the Browser, with the
    /// Panel's revision when it was pressed and whether the chrome lands.
    Act(Action, u64, bool),
}

/// A Browser ask on its way and what its answer does. The tabs themselves
/// come from the Server's `Browser` messages, which it sends before each
/// reply: a reply says only whether the ask went, and what it grants.
enum Waiting {
    /// An action on the pages; `echoed` is the revision stamped for its
    /// echo (`Browsers::sent`), `closes` the tab it closes, `recovery` the
    /// page it retired, `lands` whether the chrome's address acts on the
    /// page again once it is taken (`BrowserChromeView::landed`): not once a
    /// new tab is begun.
    Action {
        ask: Ask<State>,
        echoed: Option<u64>,
        closes: Option<TabId>,
        recovery: Option<Rc<RefCell<manual::Manual>>>,
        lands: bool,
    },
    /// A page's state, reported; `generation` the native document it is of.
    Page {
        ask: Ask<State>,
        document: Document,
        generation: Option<u64>,
    },
    /// The operator's input, held until the Server authorizes it.
    Input {
        ask: Ask<u64>,
        owner: Owner,
        document: Document,
        generation: Option<u64>,
        sequence: u64,
        input: Input,
    },
    /// A hidden page the Server may let this window unload.
    Reclaim {
        ask: Ask<Option<Lease>>,
        owner: Owner,
        document: Document,
        generation: u64,
    },
    /// The unload done, or not, for the Server to record.
    Reclaimed { ask: Ask<State>, document: Document },
}

impl Waiting {
    /// The tab whose page this ask is about, when it is about one.
    fn tab(&self) -> Option<TabId> {
        match self {
            Waiting::Action { .. } => None,
            Waiting::Page { document, .. }
            | Waiting::Input { document, .. }
            | Waiting::Reclaim { document, .. }
            | Waiting::Reclaimed { document, .. } => Some(document.tab),
        }
    }
}

struct Page {
    web: Entity<WebView>,
    native: Rc<dyn BrowserView>,
    document: Rc<Cell<Document>>,
    acknowledged: Cell<Option<(Document, u64)>>,
    pending_navigation: RefCell<Option<PendingNavigation>>,
    manual: Rc<RefCell<manual::Manual>>,
}
impl Browsers {
    /// No Browser yet, with its views made and the recent pages as `dir`
    /// has them. The root draws every view into the Browser's body, so a
    /// change in one redraws the window.
    pub(super) fn new(dir: &std::path::Path, cx: &mut Context<CockpitView>) -> Self {
        let made = Self {
            threads: BTreeMap::new(),
            events: Default::default(),
            reveal: BTreeMap::new(),
            sent: BTreeMap::new(),
            controls: Controls::default(),
            chrome: cx.new(|_| BrowserChromeView::default()),
            dialog: cx.new(|_| BrowserDialogView::default()),
            review: cx.new(|_| BrowserReviewView::default()),
            start: cx.new(|_| BrowserStartView::new(dir)),
        };
        cx.observe(&made.chrome, |_, _, cx| cx.notify()).detach();
        cx.observe(&made.dialog, |_, _, cx| cx.notify()).detach();
        cx.observe(&made.review, |_, _, cx| cx.notify()).detach();
        cx.observe(&made.start, |_, _, cx| cx.notify()).detach();
        made
    }

    /// Whether any Browser has a live tab or a page open: the pump keeps
    /// its beat for it, since a page's events, the engine's start and a
    /// control's answer do not ring (ADR 0041).
    pub(super) fn live(&self) -> bool {
        self.threads.values().any(|browser| {
            !browser.pages.is_empty() || browser.state.tabs.iter().any(|tab| tab.live)
        })
    }

    /// Every Thread `keep` refuses takes its browser with it: its pages
    /// close here, as when the Server detaches; the Server deleted its side
    /// with the Thread.
    pub(super) fn retain_threads(&mut self, keep: impl Fn(ThreadKey) -> bool + Copy, cx: &mut gpui::App) {
        self.threads.retain(|key, _| keep(*key));
        self.reveal.retain(|key, _| keep(*key));
        self.sent.retain(|key, _| keep(*key));
        self.chrome.update(cx, |chrome, _| chrome.retain_threads(keep));
        self.dialog.update(cx, |dialog, _| dialog.retain_threads(keep));
        self.review.update(cx, |review, _| review.retain_threads(keep));
    }

    #[cfg(test)]
    pub(super) fn held_for_test(&self, thread: ThreadKey, cx: &gpui::App) -> usize {
        let this = |key: &&ThreadKey| **key == thread;
        self.threads.keys().filter(this).count()
            + self.reveal.keys().filter(this).count()
            + self.sent.keys().filter(this).count()
            + self.chrome.read(cx).held_for_test(thread)
            + self.dialog.read(cx).held_for_test(thread)
            + self.review.read(cx).held_for_test(thread)
    }

    /// `thread`'s tabs as the window last had them from the Server, and
    /// its Browser's notice.
    #[cfg(test)]
    pub(super) fn shown_for_test(&self, thread: ThreadKey) -> Option<(State, Option<String>)> {
        let browser = self.threads.get(&thread)?;
        Some((browser.state.clone(), browser.error.clone()))
    }

    /// How many of `thread`'s asks the Server has yet to answer.
    #[cfg(test)]
    pub(super) fn unanswered_for_test(&self, thread: ThreadKey) -> usize {
        self.threads
            .get(&thread)
            .map_or(0, |browser| usize::from(browser.attaching.is_some()) + browser.waiting.len())
    }
}

/// The page `request` controls in `threads`, while the control may still
/// run there. Rechecked at queue dispatch and after native attachment
/// becomes Ready; the latter additionally checks the exact native document
/// and epoch.
fn control_page<'a>(threads: &'a Threads, request: &ControlRequest) -> Option<&'a Page> {
    if !request.control.supported() {
        return None;
    }
    let browser = threads.get(&request.thread)?;
    if browser.owner != Some(request.owner)
        || !browser.pages.values().all(|page| {
            let manual = page.manual.borrow();
            manual.revision <= request.revision
                && (request.control.observation() || !manual.active)
        })
    {
        return None;
    }
    browser.pages.get(&request.document.tab).filter(|page| {
        let manual = page.manual.borrow();
        page.document.get() == request.document
            && page.pending_navigation.borrow().is_none()
            && (!matches!(request.control, ferrite_core::browser::Control::Screenshot)
                || !page.native.state().loading)
            && manual.revision <= request.revision
            && (request.control.observation() || !manual.active)
    })
}

impl Drop for Page {
    fn drop(&mut self) {
        // Running work retains its local protection handle. Fence the native
        // attachment before that handle can outlive the owning page/window.
        self.manual.borrow_mut().cancel();
        self.manual.borrow_mut().capture_pause(false);
        self.native.set_agent_paused(true);
    }
}
struct PendingNavigation {
    generation: u64,
    previous_url: String,
    destination: Option<String>,
    history: bool,
}
impl PendingNavigation {
    fn settled(&self, state: &BrowserState) -> bool {
        if state.document_generation != self.generation || state.error.is_some() {
            return true;
        }
        if state.loading {
            return false;
        }
        // Fragment/history navigation can settle without a new document. A
        // different earlier intent settling must not complete this one.
        match &self.destination {
            Some(destination) => url::Url::parse(destination).is_ok_and(|destination| {
                url::Url::parse(&state.url).is_ok_and(|url| url == destination)
            }),
            None => self.history && state.url != self.previous_url,
        }
    }
}

enum Event {
    Restore(ThreadKey, TabId),
    Input(ThreadKey, Owner, Document, Option<u64>, u64, Input),
    SettledInput(ThreadKey, Owner, Document, u64),
    Changed(ThreadKey, Owner, PageState, Option<u64>),
}

impl CockpitView {
    pub(super) fn ensure_browser(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.browsers.chrome
            .update(cx, |chrome, cx| chrome.make(thread, cx));
        self.browsers.dialog
            .update(cx, |dialog, cx| dialog.make(thread, cx));
        self.browsers
            .threads
            .entry(thread)
            .or_insert_with(|| Browser {
                keyboard: Keyboard::new(cx),
                state: State::default(),
                owner: None,
                pages: BTreeMap::new(),
                error: None,
                dialog_drawn: Cell::new(false),
                dialog_on_screen: false,
                context: None,
                pointer: Default::default(),
                failed: BTreeMap::new(),
                annotation: None,
                native_peers: Default::default(),
                attaching: None,
                waiting: Vec::new(),
            });
    }

    /// Ask the Server for `thread`'s Browser, `then` to run once it
    /// answers; with an attach already on its way, `then` joins it.
    fn attach_browser(&mut self, thread: ThreadKey, then: Then, cx: &mut Context<Self>) {
        let browser = self.browsers.threads.get_mut(&thread).unwrap();
        if let Some(attaching) = &mut browser.attaching {
            attaching.then.push(then);
            return;
        }
        let ask = self.cockpit.update(cx, |cockpit, _| cockpit.browser_attach(thread));
        browser.attaching = Some(Attaching {
            ask,
            then: vec![then],
        });
    }

    pub(super) fn open_browser(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.ensure_browser(thread, cx);
        self.attach_browser(thread, Then::SelectActive, cx);
        self.show_browser(thread, cx);
    }

    fn show_browser(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        if let Some(index) = self.pane_for(thread) {
            self.panes[index].read(cx).preview.show_browser();
        }
        self.upsert_surface(thread, super::surfaces::SurfaceId::Browser, cx);
    }

    /// `open_browser` by the operator's own press, which the keyboard
    /// follows.
    pub(super) fn enter_browser(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.open_browser(thread, cx);
        if let Some(browser) = self.browsers.threads.get_mut(&thread) {
            browser.keyboard.opened = true;
        }
    }

    pub(super) fn browser_action(
        &mut self,
        thread: ThreadKey,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        self.act_in_browser(thread, action, true, cx);
    }

    /// `action` on `thread`'s pages; `lands` whether the chrome's address
    /// acts on the page again once the Server takes it. A page's own new
    /// window does not land while a new tab is being entered.
    fn act_in_browser(
        &mut self,
        thread: ThreadKey,
        action: Action,
        lands: bool,
        cx: &mut Context<Self>,
    ) {
        if self.defer_annotation_action(thread, action.clone(), cx) { return; }
        self.cancel_browser_capture(thread, cx);
        self.ensure_browser(thread, cx);
        let seen = self.surface_revision(thread);
        if matches!(action, Action::Open { .. }) {
            self.browsers.reveal.entry(thread).or_insert(seen);
        }
        if self.browsers.threads[&thread].owner.is_none() {
            self.attach_browser(thread, Then::Act(action, seen, lands), cx);
            return;
        }
        self.act_on_pages(thread, action, seen, lands, cx);
    }

    /// `action` asked of the Server for the Browser this window owns,
    /// `seen` the Panel's revision when it was pressed.
    fn act_on_pages(
        &mut self,
        thread: ThreadKey,
        action: Action,
        seen: u64,
        lands: bool,
        cx: &mut Context<Self>,
    ) {
        // Only an action the Server accepts is echoed back to claim this revision.
        let echoed = matches!(action, Action::Open { .. } | Action::Select { .. }).then_some(seen);
        let closes = match &action {
            Action::Close { tab } => Some(*tab),
            _ => None,
        };
        let recovery_tab = match &action {
            Action::Reload { document } => Some(document.tab),
            _ => closes,
        };
        let recovery = recovery_tab.and_then(|tab| {
            self.browsers
                .threads
                .get(&thread)
                .and_then(|browser| browser.pages.get(&tab))
                .map(|page| page.manual.clone())
        });
        if let Some(manual) = &recovery {
            let settled = manual.borrow_mut().retire_for_action();
            if let (Some((document, revision)), Some(owner)) =
                (settled, self.browsers.threads[&thread].owner)
            {
                self.cockpit
                    .update(cx, |cockpit, _| cockpit.browser_settled(thread, owner, document, revision));
            }
        }
        let ask = self.cockpit.update(cx, |cockpit, _| cockpit.browser(thread, action));
        // Its echo arrives before its answer, so it is stamped as it goes.
        if let Some(seen) = echoed {
            self.browsers.sent.entry(thread).or_default().push_back(seen);
        }
        self.browsers.threads.get_mut(&thread).unwrap().waiting.push(Waiting::Action {
            ask,
            echoed,
            closes,
            recovery,
            lands,
        });
    }

    /// The Server's answers to each Browser's asks since the last frame,
    /// after its messages: the attach first, then the rest in the order
    /// asked. An input waits for the one before it on its page.
    fn answer_browser_asks(&mut self, cx: &mut Context<Self>) {
        let threads: Vec<_> = self.browsers.threads.keys().copied().collect();
        for thread in threads {
            self.answer_browser_attach(thread, cx);
            let Some(browser) = self.browsers.threads.get_mut(&thread) else {
                continue;
            };
            let mut kept = Vec::new();
            let mut held = std::collections::BTreeSet::new();
            for waiting in std::mem::take(&mut browser.waiting) {
                let input = matches!(waiting, Waiting::Input { .. });
                let tab = waiting.tab();
                let unanswered = if input && tab.is_some_and(|tab| held.contains(&tab)) {
                    Some(waiting)
                } else {
                    self.answer_browser_ask(thread, waiting, cx)
                };
                if let Some(waiting) = unanswered {
                    if let (true, Some(tab)) = (input, tab) {
                        held.insert(tab);
                    }
                    kept.push(waiting);
                }
            }
            let browser = self.browsers.threads.get_mut(&thread).unwrap();
            kept.append(&mut browser.waiting);
            browser.waiting = kept;
        }
    }

    /// The Server's answer to this window's attach: what waited for it
    /// runs, or the Browser says why it could not attach.
    fn answer_browser_attach(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let browser = self.browsers.threads.get_mut(&thread).unwrap();
        let Some(answer) = browser
            .attaching
            .as_mut()
            .and_then(|attaching| attaching.ask.answer())
        else {
            return;
        };
        let attaching = browser.attaching.take().unwrap();
        match answer {
            Ok(_) => {
                browser.error = None;
                for then in attaching.then {
                    let browser = &self.browsers.threads[&thread];
                    match then {
                        // Never one with no owner: it would attach again.
                        // Not the operator's press: its answer leaves a new
                        // tab begun meanwhile as it is.
                        Then::SelectActive => {
                            if let (Some(tab), Some(_)) = (browser.state.active, browser.owner) {
                                self.act_in_browser(thread, Action::Select { tab }, false, cx);
                            }
                        }
                        Then::Act(action, seen, lands) => {
                            self.act_on_pages(thread, action, seen, lands, cx)
                        }
                    }
                }
            }
            Err(error) => browser.error = Some(error.to_string()),
        }
        cx.notify();
    }

    /// `waiting`'s answer, if it came, done; else `waiting` back.
    fn answer_browser_ask(
        &mut self,
        thread: ThreadKey,
        waiting: Waiting,
        cx: &mut Context<Self>,
    ) -> Option<Waiting> {
        match waiting {
            Waiting::Action {
                mut ask,
                echoed,
                closes,
                recovery,
                lands,
            } => {
                let Some(answer) = ask.answer() else {
                    return Some(Waiting::Action {
                        ask,
                        echoed,
                        closes,
                        recovery,
                        lands,
                    });
                };
                if let Some(manual) = &recovery {
                    manual.borrow().restore_pause();
                }
                let browser = self.browsers.threads.get_mut(&thread).unwrap();
                // A close pressed twice finds its page gone: it is done.
                let closed = closes.is_some_and(|tab| browser.state.tabs.iter().all(|kept| kept.id != tab));
                match answer {
                    Err(error) if !closed => {
                        browser.error = Some(error.to_string());
                        // Refused: no echo will claim its stamp.
                        if let (Some(seen), Some(sent)) = (echoed, self.browsers.sent.get_mut(&thread)) {
                            if let Some(at) = sent.iter().rposition(|stamp| *stamp == seen) {
                                sent.remove(at);
                            }
                        }
                    }
                    _ => {
                        browser.error = None;
                        browser.sync_documents(cx, false);
                        if lands {
                            self.browsers.chrome
                                .update(cx, |chrome, _| chrome.landed(thread));
                        }
                    }
                }
                cx.notify();
            }
            Waiting::Page {
                mut ask,
                document,
                generation,
            } => {
                let Some(answer) = ask.answer() else {
                    return Some(Waiting::Page {
                        ask,
                        document,
                        generation,
                    });
                };
                let browser = self.browsers.threads.get_mut(&thread).unwrap();
                match answer {
                    Ok(_) => {
                        if let (Some(generation), Some(page), Some(shown)) = (
                            generation,
                            browser.pages.get(&document.tab),
                            browser.state.tabs.iter().find(|shown| shown.id == document.tab),
                        ) {
                            page.acknowledged.set(Some((shown.document(), generation)));
                        }
                        browser.sync_documents(cx, true);
                    }
                    Err(error) => {
                        browser.refused(document, error);
                        cx.notify();
                    }
                }
            }
            Waiting::Input {
                mut ask,
                owner,
                document,
                generation,
                sequence,
                input,
            } => {
                let Some(answer) = ask.answer() else {
                    return Some(Waiting::Input {
                        ask,
                        owner,
                        document,
                        generation,
                        sequence,
                        input,
                    });
                };
                let browser = &self.browsers.threads[&thread];
                let page = browser
                    .pages
                    .get(&document.tab)
                    .filter(|_| browser.owner == Some(owner));
                let settled = match answer {
                    Ok(revision) => match page {
                        // The page went while the Server answered: its input
                        // is over.
                        None => Some((document, revision)),
                        // The page moved on while it was asked: a new
                        // document, or an action that retired this one.
                        Some(page)
                            if page.document.get() != document
                                || generation != Some(page.native.state().document_generation)
                                || page.manual.borrow().retired(sequence) =>
                        {
                            page.manual
                                .borrow_mut()
                                .acknowledge(sequence, document, revision);
                            page.manual.borrow_mut().discard(sequence, manual::Finish::Stale)
                        }
                        Some(page) if page.manual.borrow().valid(sequence) => {
                            page.manual
                                .borrow_mut()
                                .acknowledge(sequence, document, revision);
                            page.native.input(input);
                            None
                        }
                        // Its gesture ended while it was asked (the pointer
                        // left, the window lost the operator): the page still
                        // has what the operator did, and nothing holds the
                        // Server's revision for it.
                        Some(page) => {
                            page.native.input(input);
                            Some((document, revision))
                        }
                    },
                    Err(error) => {
                        let settled = page.and_then(|page| page.manual.borrow_mut().discard(sequence, manual::Finish::Refused));
                        self.browsers.threads.get_mut(&thread).unwrap().refused(document, error);
                        cx.notify();
                        settled
                    }
                };
                if let Some((document, revision)) = settled {
                    self.cockpit
                        .update(cx, |cockpit, _| cockpit.browser_settled(thread, owner, document, revision));
                }
            }
            Waiting::Reclaim {
                mut ask,
                owner,
                document,
                generation,
            } => {
                let Some(answer) = ask.answer() else {
                    return Some(Waiting::Reclaim {
                        ask,
                        owner,
                        document,
                        generation,
                    });
                };
                let browser = self.browsers.threads.get_mut(&thread).unwrap();
                let lease = match answer {
                    Ok(Some(lease)) => lease,
                    Ok(None) => return None,
                    Err(error) => {
                        browser.refused(document, error);
                        cx.notify();
                        return None;
                    }
                };
                // The Server reserved the page; the window unloads it only
                // if it is still the document reserved.
                let released = match browser.pages.get(&document.tab) {
                    Some(page) if page.native.state().document_generation == generation => {
                        match page.native.try_release() {
                            Ok(released) => released,
                            Err(error) => {
                                browser.error = Some(error);
                                false
                            }
                        }
                    }
                    Some(page) => {
                        page.web.update(cx, |web, cx| web.refresh_browser_state(cx));
                        false
                    }
                    None => false,
                };
                let ask = self
                    .cockpit
                    .update(cx, |cockpit, _| cockpit.browser_reclaimed(thread, owner, lease, released));
                self.browsers
                    .threads
                    .get_mut(&thread)
                    .unwrap()
                    .waiting
                    .push(Waiting::Reclaimed { ask, document });
            }
            Waiting::Reclaimed { mut ask, document } => {
                let Some(answer) = ask.answer() else {
                    return Some(Waiting::Reclaimed { ask, document });
                };
                let browser = self.browsers.threads.get_mut(&thread).unwrap();
                match answer {
                    Ok(_) => {
                        browser.pages.retain(|id, _| {
                            browser
                                .state
                                .tabs
                                .iter()
                                .any(|tab| tab.id == *id && tab.live)
                        });
                        browser.sync_documents(cx, false);
                    }
                    Err(error) => browser.refused(document, error),
                }
                cx.notify();
            }
        }
        None
    }

    pub(super) fn pump_browsers(&mut self, cx: &mut Context<Self>) {
        self.hand_side_chat_opens(cx);
        self.pump_browser_annotations(cx);
        // A Browser of a machine whose Server went: its answers went with
        // the link. One gone for a restart shows its pages as they were
        // until the Server it comes back to says how they stand.
        let cockpit = self.cockpit.read(cx);
        for (thread, browser) in &mut self.browsers.threads {
            let restarting = match cockpit.server(thread.machine()) {
                Some(ferrite_client::cockpit::ServerState::Restarting) => true,
                Some(ferrite_client::cockpit::ServerState::Detached { .. }) => false,
                _ => continue,
            };
            browser.attaching = None;
            browser.waiting.clear();
            if restarting {
                continue;
            }
            browser.pages.clear();
            browser.owner = None;
            browser.state.owner = None;
            for tab in &mut browser.state.tabs {
                tab.live = false;
                tab.loading = false;
            }
            browser.error =
                Some("Browser disconnected. Reconnect Ferrite to resume this page.".into());
        }
        let requests: Vec<_> = self
            .panes
            .iter()
            .flat_map(|pane| {
                let thread = pane.thread();
                pane.read(cx).preview
                    .take_browser_urls()
                    .into_iter()
                    .map(move |url| (thread, url))
            })
            .collect();
        for (thread, url) in requests {
            if let Some(thread) = thread {
                self.browser_action(thread, Action::Open { url }, cx);
            }
        }
        self.apply_browser_messages(cx);
        self.answer_browser_asks(cx);
        self.drain_browser_events(cx);
        for (thread, seen) in std::mem::take(&mut self.browsers.reveal) {
            match self.pane_for(thread) {
                Some(index) => {
                    if self.reveal_surface(thread, super::surfaces::SurfaceId::Browser, seen, cx) {
                        self.panes[index].read(cx).preview.show_browser();
                    }
                }
                None => {
                    self.browsers.reveal.insert(thread, seen);
                }
            }
        }
        self.serve_page_requests(cx);
        self.realize_browser_pages(cx);
        self.tend_browser_pages(cx);
        self.cockpit.update(cx, |cockpit, cx| {
            self.browsers.controls.pump(&self.browsers.threads, cockpit, cx)
        });
    }

    /// The Server's word since the last frame: a control a provider asks
    /// for, and each Browser's tabs and owner as they now stand, with the
    /// navigation it asked of a page.
    fn apply_browser_messages(&mut self, cx: &mut Context<Self>) {
        for (thread, message) in self.cockpit.update(cx, |cockpit, _| cockpit.take_browser_messages()) {
            let message = match message {
                ferrite_core::protocol::ServerMessage::BrowserRequest {
                    request,
                    thread: _,
                    owner,
                    document,
                    revision,
                    control,
                    dispatch,
                } => {
                    self.browsers.controls.push(ControlRequest {
                        request,
                        thread,
                        owner,
                        document,
                        revision,
                        control,
                        dispatch,
                    });
                    continue;
                }
                other => other,
            };
            let ferrite_core::protocol::ServerMessage::Browser {
                thread: _,
                owner,
                state,
                action,
                owned,
            } = message
            else {
                continue;
            };
            self.ensure_browser(thread, cx);
            if matches!(action, Some(Action::Open { .. } | Action::Select { .. })) {
                let seen = self
                    .browsers
                    .sent
                    .get_mut(&thread)
                    .and_then(std::collections::VecDeque::pop_front)
                    .unwrap_or_else(|| self.surface_revision(thread));
                self.browsers.reveal.entry(thread).or_insert(seen);
            }
            let browser = self.browsers.threads.get_mut(&thread).unwrap();
            browser.state = state;
            if !owned
                || browser
                    .owner
                    .is_some_and(|previous| Some(previous) != owner)
            {
                browser.pages.clear();
            }
            browser.owner = if owned { owner } else { None };
            if !owned {
                continue;
            }
            browser.sync_documents(cx, action.is_none());
            browser.pages.retain(|id, _| {
                browser
                    .state
                    .tabs
                    .iter()
                    .any(|tab| tab.id == *id && tab.live)
            });
            // Navigation commands operate on the exact existing view. The Server
            // has already validated the Thread, owner and previous generation.
            if let Some(action) = action {
                let document = match &action {
                    Action::Navigate { document, .. }
                    | Action::Back { document }
                    | Action::Forward { document }
                    | Action::Reload { document } => Some(*document),
                    _ => None,
                };
                if let Some(document) = document {
                    if let Some(page) = browser.pages.get(&document.tab) {
                        let before = page.native.state();
                        *page.pending_navigation.borrow_mut() = Some(PendingNavigation {
                            generation: before.document_generation,
                            previous_url: before.url,
                            destination: match &action {
                                Action::Navigate { url, .. } => Some(url.clone()),
                                _ => None,
                            },
                            history: matches!(action, Action::Back { .. } | Action::Forward { .. }),
                        });
                        let result = match action {
                            Action::Navigate { url, .. } => page.native.navigate(&url),
                            Action::Back { .. } => page.native.back(),
                            Action::Forward { .. } => page.native.forward(),
                            Action::Reload { .. } => page.native.reload(),
                            _ => unreachable!("navigation document checked above"),
                        };
                        if result.is_ok() {
                            browser.error = None;
                        }
                        if let Err(error) = result {
                            page.pending_navigation.borrow_mut().take();
                            browser.error = Some(error.clone());
                            if let (Some(owner), Some(tab)) = (
                                browser.owner,
                                browser.state.tabs.iter().find(|tab| tab.id == document.tab),
                            ) {
                                self.browsers.events.borrow_mut().push(Event::Changed(
                                    thread,
                                    owner,
                                    failed_page(tab, error),
                                    Some(page.native.state().document_generation),
                                ));
                            }
                        }
                    }
                }
            }
            cx.notify();
        }
    }

    /// What the pages said since the last frame (`Event`): a restored tab
    /// to select, the operator's input, a page's state for the Server.
    fn drain_browser_events(&mut self, cx: &mut Context<Self>) {
        let mut events = std::mem::take(&mut *self.browsers.events.borrow_mut())
            .into_iter()
            .peekable();
        while let Some(event) = events.next() {
            match event {
                Event::Restore(thread, tab) => {
                    if !matches!(
                        self.cockpit.read(cx).server(thread.machine()),
                        Some(ferrite_client::cockpit::ServerState::Attached { .. })
                    ) {
                        continue;
                    }
                    if self.browsers.threads.get(&thread).is_some_and(|browser| {
                        browser
                            .state
                            .tabs
                            .iter()
                            .any(|page| page.id == tab && !page.live)
                    }) {
                        // Not the operator's press: its answer leaves the
                        // address entry, a pending new tab too, as it is.
                        self.act_in_browser(thread, Action::Select { tab }, false, cx);
                    }
                }
                Event::SettledInput(thread, owner, document, revision) => {
                    self.cockpit
                        .update(cx, |cockpit, _| cockpit.browser_settled(thread, owner, document, revision));
                }
                Event::Input(thread, owner, document, generation, sequence, input) => {
                    let Some(browser) = self
                        .browsers
                        .threads
                        .get(&thread)
                        .filter(|browser| browser.owner == Some(owner))
                    else {
                        continue;
                    };
                    let Some(page) = browser.pages.get(&document.tab) else {
                        continue;
                    };
                    if page.document.get() != document
                        || generation != Some(page.native.state().document_generation)
                        || !page.manual.borrow().valid(sequence)
                    {
                        let settled = page.manual.borrow_mut().discard(sequence, manual::Finish::Stale);
                        if let Some((document, revision)) = settled {
                            self.cockpit
                                .update(cx, |cockpit, _| cockpit.browser_settled(thread, owner, document, revision));
                        }
                        continue;
                    }
                    // The page has it once the Server authorizes it
                    // (`answer_browser_ask`).
                    let ask = self.cockpit.update(cx, |cockpit, _| cockpit.browser_input(thread, owner, document));
                    self.browsers.threads.get_mut(&thread).unwrap().waiting.push(Waiting::Input {
                        ask,
                        owner,
                        document,
                        generation,
                        sequence,
                        input,
                    });
                }
                Event::Changed(thread, owner, mut page, mut generation) => {
                    while let Some(Event::Changed(next_thread, next_owner, next_page, _)) =
                        events.peek()
                    {
                        if *next_thread != thread
                            || *next_owner != owner
                            || next_page.document != page.document
                        {
                            break;
                        }
                        let Some(Event::Changed(_, _, mut next, next_generation)) = events.next()
                        else {
                            unreachable!()
                        };
                        next.navigation |= page.navigation;
                        page = next;
                        generation = next_generation;
                    }
                    let Some(browser) = self
                        .browsers
                        .threads
                        .get(&thread)
                        .filter(|browser| browser.owner == Some(owner))
                    else {
                        continue;
                    };
                    if !browser
                        .state
                        .tabs
                        .iter()
                        .any(|tab| tab.document() == page.document)
                    {
                        continue;
                    }
                    if let Some(native) = browser.pages.get(&page.document.tab) {
                        let current = native.native.state();
                        if generation != Some(current.document_generation) {
                            native
                                .web
                                .update(cx, |web, cx| web.refresh_browser_state(cx));
                            continue;
                        }
                        if native
                            .pending_navigation
                            .borrow()
                            .as_ref()
                            .is_some_and(|pending| !pending.settled(&current))
                        {
                            // Retain the service's loading/Unknown state while
                            // the old native document is still on screen.
                            continue;
                        }
                        if native.pending_navigation.borrow().is_some() {
                            page.url = current.url;
                            page.loading = current.loading;
                            page.can_back = current.can_back;
                            page.can_forward = current.can_forward;
                            page.error = current.error;
                            page.dirty = match current.dirty {
                                ferrite_pane::visual::web::BrowserDirty::Clean => {
                                    ferrite_core::browser::Dirty::Clean
                                }
                                ferrite_pane::visual::web::BrowserDirty::Dirty => {
                                    ferrite_core::browser::Dirty::Dirty
                                }
                                ferrite_pane::visual::web::BrowserDirty::Unknown => {
                                    ferrite_core::browser::Dirty::Unknown
                                }
                            };
                            native.pending_navigation.borrow_mut().take();
                        }
                    }
                    page.visible = browser
                        .pages
                        .get(&page.document.tab)
                        .is_some_and(|page| page.web.read(cx).browser_visible());
                    let document = page.document;
                    let ask = self.cockpit.update(cx, |cockpit, _| cockpit.browser_page(thread, owner, page));
                    self.browsers.threads.get_mut(&thread).unwrap().waiting.push(Waiting::Page {
                        ask,
                        document,
                        generation,
                    });
                }
            }
        }
    }

    /// Only the selected live tab is realized. Restored metadata does not
    /// start Chromium until an explicit selection or open marks it live.
    /// The chrome's address field follows each active page as it goes.
    fn realize_browser_pages(&mut self, cx: &mut Context<Self>) {
        let events = self.browsers.events.clone();
        for (thread, browser) in &mut self.browsers.threads {
            let Some(owner) = browser
                .owner
                .filter(|owner| Some(*owner) == browser.state.owner)
            else {
                continue;
            };
            let tab = browser
                .state
                .tabs
                .iter()
                .find(|tab| Some(tab.id) == browser.state.active);
            self.browsers.chrome.update(cx, |chrome, cx| {
                chrome.follow(*thread, tab.map(|tab| (tab.id, tab.url.as_str())), cx)
            });
            let Some(tab) = tab else {
                continue;
            };
            if !tab.live
                || browser.pages.contains_key(&tab.id)
                || browser.failed.get(&tab.id) == Some(&tab.document())
            {
                continue;
            }
            let engine = match Visuals::engine(cx) {
                Availability::Ready(engine) => engine,
                Availability::Starting => continue,
                Availability::Unavailable(why) => {
                    let error = why.to_string();
                    browser.failed.insert(tab.id, tab.document());
                    events.borrow_mut().push(Event::Changed(
                        *thread,
                        owner,
                        failed_page(tab, error.clone()),
                        None,
                    ));
                    browser.error = Some(error);
                    continue;
                }
            };
            let document = Rc::new(Cell::new(tab.document()));
            let thread = *thread;
            let id = tab.id;
            let input_events = events.clone();
            let changed_events = events.clone();
            let changed_document = document.clone();
            let last = RefCell::new(None);
            let native_generation = Rc::new(Cell::new(None));
            let input_generation = native_generation.clone();
            let input_document = document.clone();
            let manual = Rc::new(RefCell::new(manual::Manual::default()));
            let input_manual = manual.clone();
            let web = WebView::browser(
                engine,
                &tab.url,
                BrowserViewport {
                    width: 800,
                    height: 600,
                    scale: 1.,
                },
                Rc::new(move |input| {
                    if matches!(input, Input::Leave) {
                        // Lifecycle Leave cancels, never begins, intervention.
                        let settled = input_manual.borrow_mut().finish(manual::Finish::Leave);
                        if let Some((document, revision)) = settled {
                            input_events
                                .borrow_mut()
                                .push(Event::SettledInput(thread, owner, document, revision));
                        }
                    } else if let Some(sequence) = input_manual.borrow_mut().capture(&input) {
                        input_events.borrow_mut().push(Event::Input(
                            thread,
                            owner,
                            input_document.get(),
                            input_generation.get(),
                            sequence,
                            input,
                        ));
                    }
                }),
                Rc::new(move |state: &BrowserState| {
                    let changed_generation = native_generation
                        .replace(Some(state.document_generation))
                        .is_some_and(|generation| generation != state.document_generation);
                    // Every observed native commit invalidates prior page
                    // references, including a commit after a service intent.
                    // Extra generations are safer than hiding a link navigation.
                    let navigation = changed_generation;
                    let page = PageState {
                        visible: false,
                        navigation,
                        document: changed_document.get(),
                        url: state.url.clone(),
                        loading: state.loading,
                        can_back: state.can_back,
                        can_forward: state.can_forward,
                        error: state.error.clone(),
                        dirty: match state.dirty {
                            ferrite_pane::visual::web::BrowserDirty::Clean => {
                                ferrite_core::browser::Dirty::Clean
                            }
                            ferrite_pane::visual::web::BrowserDirty::Dirty => {
                                ferrite_core::browser::Dirty::Dirty
                            }
                            ferrite_pane::visual::web::BrowserDirty::Unknown => {
                                ferrite_core::browser::Dirty::Unknown
                            }
                        },
                    };
                    if last.borrow().as_ref() != Some(&page) {
                        *last.borrow_mut() = Some(page.clone());
                        changed_events.borrow_mut().push(Event::Changed(
                            thread,
                            owner,
                            page,
                            Some(state.document_generation),
                        ));
                    }
                }),
                cx,
            );
            match web {
                Ok(web) => {
                    let native = web
                        .read(cx)
                        .browser_handle()
                        .expect("browser host has its native page");
                    manual
                        .borrow_mut()
                        .join(browser.native_peers.clone(), id.0, native.clone());
                    manual.borrow_mut().server_protection(tab.protected);
                    let pending_navigation =
                        (native.state().document_generation == 0).then(|| PendingNavigation {
                            generation: 0,
                            previous_url: String::new(),
                            destination: Some(tab.url.clone()),
                            history: false,
                        });
                    browser.pages.insert(
                        id,
                        Page {
                            web,
                            native,
                            document,
                            acknowledged: Cell::new(None),
                            pending_navigation: RefCell::new(pending_navigation),
                            manual,
                        },
                    );
                    browser.error = None;
                    // The page is new to the Surface: nothing else says so
                    // when the engine came up after the Server's message.
                    cx.notify();
                }
                Err(error) => {
                    browser.failed.insert(tab.id, tab.document());
                    events.borrow_mut().push(Event::Changed(
                        thread,
                        owner,
                        failed_page(tab, error.clone()),
                        None,
                    ));
                    browser.error = Some(error);
                }
            }
        }
    }

    /// What websites asked of the window since the last frame: pages to open,
    /// a right-click to answer, a script dialog to show.
    fn serve_page_requests(&mut self, cx: &mut Context<Self>) {
        let mut windows = Vec::new();
        let mut menus = Vec::new();
        for (thread, browser) in &mut self.browsers.threads {
            let new_tab = self.browsers.chrome.read(cx).new_tab(*thread);
            let shown = browser.shown_tab(new_tab).map(|tab| tab.id);
            for (id, page) in &browser.pages {
                windows.extend(
                    page.native
                        .take_new_windows()
                        .into_iter()
                        .map(|url| (*thread, url)),
                );
                let context = page.native.take_context();
                if Some(*id) != shown {
                    continue;
                }
                if let Some(context) = context {
                    menus.push((*thread, browser.pointer.get()));
                    browser.context = Some(context);
                }
            }
        }
        let threads: Vec<_> = self.browsers.threads.keys().copied().collect();
        for thread in threads {
            let asked = self.browser_dialog_inputs(thread, cx);
            self.browsers.dialog
                .update(cx, |dialog, cx| dialog.sync(thread, asked, cx));
        }
        for (thread, url) in windows {
            // The field stays the new tab's being entered, if one is.
            let new_tab = self.browsers.chrome.read(cx).new_tab(thread);
            self.act_in_browser(thread, Action::Open { url }, !new_tab, cx);
        }
        for (thread, at) in menus {
            self.open_context_menu(MenuTarget::BrowserPage(thread), at, cx);
        }
    }

    fn finish_browser_interaction(
        &mut self,
        thread: ThreadKey,
        owner: Owner,
        tab: TabId,
        reason: manual::Finish,
        cx: &mut gpui::App,
    ) {
        let Some(browser) = self
            .browsers
            .threads
            .get(&thread)
            .filter(|browser| browser.owner == Some(owner))
        else {
            return;
        };
        let Some(page) = browser.pages.get(&tab) else {
            return;
        };
        let settled = page.manual.borrow_mut().finish(reason);
        if let Some((document, revision)) = settled {
            self.cockpit
                .update(cx, |cockpit, _| cockpit.browser_settled(thread, owner, document, revision));
        }
    }

    fn tend_browser_pages(&mut self, cx: &mut Context<Self>) {
        let mut settled = Vec::new();
        for (thread, browser) in &self.browsers.threads {
            let Some(owner) = browser.owner else {
                continue;
            };
            for (tab, page) in &browser.pages {
                let manual = page.manual.borrow();
                if !manual.active {
                    continue;
                }
                let reason = if !self.cockpit.read(cx).window_active() {
                    manual::Finish::WindowInactive
                } else if !page.web.read(cx).browser_visible() {
                    manual::Finish::Hidden
                } else if manual.due() {
                    manual::Finish::Quiet
                } else {
                    continue;
                };
                settled.push((*thread, owner, *tab, reason));
            }
        }
        for (thread, owner, tab, reason) in settled {
            self.finish_browser_interaction(thread, owner, tab, reason, cx);
        }
        let mut visits = Vec::new();
        for browser in self.browsers.threads.values() {
            for page in browser.pages.values() {
                let state = page.native.state();
                let settled = !state.loading && state.error.is_none() && state.document_generation > 0;
                if settled && page.web.read(cx).browser_visible() {
                    visits.push((state.url, state.title));
                }
            }
        }
        self.browsers.start.update(cx, |start, cx| {
            for (url, title) in visits {
                start.visit(&url, &title, cx);
            }
        });
        // Visibility comes from the actual host, including selected tabs in
        // Threads that are no longer on screen. Selection is not visibility.
        let mut visibility = Vec::new();
        for (thread, browser) in &self.browsers.threads {
            let Some(owner) = browser.owner else { continue };
            for tab in &browser.state.tabs {
                let Some(page) = browser.pages.get(&tab.id) else {
                    continue;
                };
                let visible = page.web.read(cx).browser_visible();
                // A report on its way says it already; its broadcast will.
                if tab.visible != visible && !browser.asking(tab.id, |waiting| matches!(waiting, Waiting::Page { .. })) {
                    visibility.push((
                        *thread,
                        owner,
                        PageState {
                            document: tab.document(),
                            navigation: false,
                            visible,
                            url: tab.url.clone(),
                            loading: tab.loading,
                            can_back: tab.can_back,
                            can_forward: tab.can_forward,
                            error: tab.error.clone(),
                            dirty: tab.dirty,
                        },
                    ));
                }
            }
        }
        for (thread, owner, page) in visibility {
            let document = page.document;
            let ask = self.cockpit.update(cx, |cockpit, _| cockpit.browser_page(thread, owner, page));
            self.browsers.threads.get_mut(&thread).unwrap().waiting.push(Waiting::Page {
                ask,
                document,
                generation: None,
            });
        }
        let focused = self.board_thread(cx);
        let mut candidates = Vec::new();
        for (thread, browser) in &self.browsers.threads {
            let Some(owner) = browser.owner else { continue };
            for tab in &browser.state.tabs {
                let Some(page) = browser.pages.get(&tab.id) else {
                    continue;
                };
                if tab.live
                    && !tab.visible
                    && !tab.loading
                    && !tab.protected
                    && tab.dirty == ferrite_core::browser::Dirty::Clean
                    && !page.web.read(cx).browser_visible()
                    && page.native.state().dirty == ferrite_pane::visual::web::BrowserDirty::Clean
                    && !(Some(*thread) == focused && Some(tab.id) == browser.state.active)
                    && !browser.asking(tab.id, |waiting| {
                        matches!(waiting, Waiting::Reclaim { .. } | Waiting::Reclaimed { .. })
                    })
                {
                    if let Some((document, generation)) =
                        page.acknowledged.get().filter(|(document, generation)| {
                            *document == tab.document()
                                && *generation == page.native.state().document_generation
                        })
                    {
                        candidates.push((*thread, owner, document, generation));
                    }
                }
            }
        }
        // Immediate state-based release is provisional; no unmeasured timer or
        // memory budget is imposed. The Server reserves before native release
        // (`answer_browser_ask`).
        for (thread, owner, document, generation) in candidates {
            let ask = self.cockpit.update(cx, |cockpit, _| cockpit.browser_reclaim(thread, owner, document));
            self.browsers.threads.get_mut(&thread).unwrap().waiting.push(Waiting::Reclaim {
                ask,
                owner,
                document,
                generation,
            });
        }
    }

    /// Whether `thread`'s Browser shows no page of its own.
    pub(super) fn browser_start_shown(
        &self,
        thread: ThreadKey,
        cx: &gpui::App,
    ) -> bool {
        let new_tab = self.browsers.chrome.read(cx).new_tab(thread);
        self.browsers
            .threads
            .get(&thread)
            .is_some_and(|browser| browser.shown_tab(new_tab).is_none())
    }

    fn browser_start(&self, thread: ThreadKey, cx: &mut Context<Self>) -> AnyElement {
        let elsewhere = self
            .cockpit
            .read(cx)
            .bridge(thread.machine())
            .map(|bridge| bridge.name().to_owned());
        let servers = self.panel.overview.update(cx, |overview, cx| {
            overview.servers_section(thread, elsewhere.as_deref(), cx)
        });
        self.browsers
            .start
            .update(cx, |start, cx| start.body(thread, servers, cx))
    }

    pub(super) fn on_open_recent(
        &mut self,
        _: &Entity<BrowserStartView>,
        OpenRecent(thread, url): &OpenRecent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_listed_page(*thread, url, window, cx);
    }

    pub(super) fn browser_body(
        &self,
        thread: Option<ThreadKey>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use ferrite_ui::theme::*;
        let Some(thread) = thread else {
            return div()
                .p(px(16.))
                .child("Send a prompt to create a Thread before opening its browser.")
                .into_any_element();
        };
        let (Some(browser), Some(inputs)) = (
            self.browsers.threads.get(&thread),
            self.browser_chrome_inputs(thread, cx),
        ) else {
            return div()
                .p(px(16.))
                .child("Enter a website address to browse here.")
                .into_any_element();
        };
        if let Some(tab) = browser
            .state
            .tabs
            .iter()
            .find(|tab| Some(tab.id) == browser.state.active && !tab.live)
        {
            self.browsers
                .events
                .borrow_mut()
                .push(Event::Restore(thread, tab.id));
        }
        let chrome = self
            .browsers.chrome
            .update(cx, |chrome, cx| chrome.bar(thread, inputs, cx));
        let active = browser.shown_tab(self.browsers.chrome.read(cx).new_tab(thread));
        let failure = browser
            .error
            .as_ref()
            .or_else(|| active.and_then(|tab| tab.error.as_ref()));
        let body = active
            .and_then(|tab| browser.pages.get(&tab.id))
            .map(|page| page.web.clone());
        let retry = failure.is_some().then(|| active.map(|tab| tab.document())).flatten();
        let notice = match failure {
            _ if browser.annotation.is_some() || self.browsers.review.read(cx).open(thread) => None,
            Some(error) if retry.is_some() => Some(format!("{error}\nEdit the address or retry.")),
            Some(error) => Some(format!("{error}\nEdit the address.")),
            None => None,
        };
        let start = (active.is_none() && notice.is_none()).then(|| self.browser_start(thread, cx));
        let find = self.browsers.chrome.read(cx).find_bar(thread, cx);
        let dialog = self
            .browsers.dialog
            .update(cx, |dialog, cx| dialog.card(thread, active.is_some(), cx));
        browser.dialog_drawn.set(dialog.is_some());
        let pointer = browser.pointer.clone();
        self.browser_keys(div(), thread, cx)
            .track_focus(&browser.keyboard.body)
            .debug_selector(|| "browser-preview".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .children(chrome.strip)
            .child(chrome.toolbar)
            .child(
                // The prototype's `.page`: a sunken card `S4` in.
                div()
                    .debug_selector(|| "browser-page".into())
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .mx(px(S4))
                    .mb(px(S4))
                    .rounded(px(R_CARD))
                    .bg(rgb(SUNKEN))
                    .overflow_hidden()
                    .capture_any_mouse_down(move |event, _, _| {
                        if event.button == gpui::MouseButton::Right {
                            pointer.set(event.position);
                        }
                    })
                    .child(self.annotation_browser_body(thread, body, cx))
                    .children(start.map(|start| div().absolute().top_0().left_0().size_full().child(start)))
                    .children(find.map(|bar| div().absolute().top(px(S2)).left_0().right_0().child(bar)))
                    .children(notice.map(|notice| {
                        div()
                            .debug_selector(|| "browser-notice".into())
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .flex()
                            .flex_col()
                            .gap(px(S4))
                            .items_center()
                            .justify_center()
                            .p(px(S6))
                            .rounded(px(R_CARD))
                            .bg(rgb(SUNKEN))
                            .text_color(rgb(TEXT_2))
                            .child(div().max_w_full().text_center().child(notice))
                            .children(retry.map(|document| {
                                ferrite_ui::components::button("browser-retry")
                                    .debug_selector(|| "browser-retry".into())
                                    .tab_stop(true)
                                    .child("Retry")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.browser_action(thread, Action::Reload { document }, cx)
                                    }))
                            }))
                    }))
                    .children(dialog.map(|dialog| {
                        div()
                            .track_focus(&browser.keyboard.over)
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .child(dialog)
                    })),
            )
            .into_any_element()
    }
}

impl Browser {
    /// Whether an ask `of` the kind is on its way for `tab`'s page.
    fn asking(&self, tab: TabId, of: impl Fn(&Waiting) -> bool) -> bool {
        self.waiting
            .iter()
            .any(|waiting| waiting.tab() == Some(tab) && of(waiting))
    }

    /// The Server refused what the window asked about `document`: the
    /// Browser's notice, unless the page closed or moved to another document
    /// while the ask was on its way.
    fn refused(&mut self, document: Document, error: impl std::fmt::Display) {
        if self.state.tabs.iter().any(|tab| tab.document() == document) {
            self.error = Some(error.to_string());
        }
    }

    /// A new tab is being entered: what the window asked before still goes,
    /// but its answer, however late it lands, leaves the new tab be.
    fn begin_new_tab(&mut self) {
        self.error = None;
        let asked = self.waiting.iter_mut().filter_map(|waiting| match waiting {
            Waiting::Action { lands, .. } => Some(lands),
            _ => None,
        });
        let pressed = self
            .attaching
            .iter_mut()
            .flat_map(|attaching| &mut attaching.then)
            .filter_map(|then| match then {
                Then::Act(_, _, lands) => Some(lands),
                Then::SelectActive => None,
            });
        for lands in asked.chain(pressed) {
            *lands = false;
        }
    }

    /// The page the controls act on: none while a new tab is being entered
    /// (the chrome's `new_tab`).
    fn shown_tab(&self, new_tab: bool) -> Option<&Tab> {
        self.state
            .tabs
            .iter()
            .find(|tab| Some(tab.id) == self.state.active)
            .filter(|_| !new_tab)
    }

    /// `shown_tab`'s page, once it is realized.
    fn shown_page(&self, new_tab: bool) -> Option<&Page> {
        self.pages.get(&self.shown_tab(new_tab)?.id)
    }

    fn sync_documents(&self, cx: &mut Context<CockpitView>, resample: bool) {
        for tab in &self.state.tabs {
            if let Some(page) = self.pages.get(&tab.id) {
                let changed = page.document.replace(tab.document()) != tab.document();
                if changed {
                    let _ = page.manual.borrow_mut().finish(manual::Finish::Navigated);
                }
                page.manual.borrow_mut().server_protection(tab.protected);
                if changed && resample {
                    page.web.update(cx, |web, cx| web.refresh_browser_state(cx));
                }
            }
        }
    }
}

fn failed_page(tab: &ferrite_core::browser::Tab, error: String) -> PageState {
    PageState {
        document: tab.document(),
        visible: false,
        navigation: false,
        url: tab.url.clone(),
        loading: false,
        can_back: tab.can_back,
        can_forward: tab.can_forward,
        error: Some(error),
        dirty: ferrite_core::browser::Dirty::Unknown,
    }
}

/// What the packaged window's key scenario reads of the active page.
#[cfg(feature = "browser-smoke")]
#[derive(Debug)]
pub(super) struct SmokePage {
    pub(super) title: String,
    pub(super) zoom: u16,
    pub(super) found: Option<ferrite_pane::visual::web::Found>,
    pub(super) dev_tools: bool,
    web: Entity<WebView>,
}

#[cfg(feature = "browser-smoke")]
impl SmokePage {
    pub(super) fn holds_keyboard(&self, window: &Window, cx: &gpui::App) -> bool {
        self.web.focus_handle(cx).is_focused(window)
    }
}

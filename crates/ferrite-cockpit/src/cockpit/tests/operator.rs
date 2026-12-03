//! The operator at a Cockpit window: what a test does to it is what a
//! person does (keys, typing, clicks on what is drawn, a restart) and what
//! it checks is what a person sees, or what reached the provider and the
//! disk. It holds the window's view and never hands it out, so a test on
//! it survives any change to the window's insides that keeps its face.
//!
//! It lives here, not in `ferrite_ui::testing`, because it drives the
//! whole window: the scripted provider (`Fake`), the window's saved state
//! and its key table are the Cockpit's. The reads it shares with a single
//! feature view's test (`shows`, `click`) are `ferrite_ui::testing`'s.

use super::*;
use gpui::{Bounds, MouseButton, VisualTestContext};
use std::path::{Path, PathBuf};

/// The shown Pane's Composer line: one Pane is drawn at a time, and it is
/// the focused one.
pub(super) const COMPOSER: &str = "focused-prompt-editor";

pub(super) struct Operator {
    cx: VisualTestContext,
    view: Entity<CockpitView>,
    /// The test's Server, for what stands behind it: its forge.
    server: Entity<Cockpit>,
    provider: Fake,
    /// Where the window keeps what outlives it: drafts, settings, tabs.
    saved: PathBuf,
}

impl Operator {
    /// A launch on `core` with nothing saved, the window focused at
    /// 1000 × 700 under the production key table (the Mac's).
    pub(super) fn open(cx: &mut TestAppContext, core: Cockpit, provider: &Fake) -> Self {
        let saved = Preferences::ephemeral().dir;
        Self::open_saved(cx, core, provider, &saved)
    }

    /// A launch on `core` that finds what an earlier run left in `saved`.
    pub(super) fn open_saved(
        cx: &mut TestAppContext,
        core: Cockpit,
        provider: &Fake,
        saved: &Path,
    ) -> Self {
        Self::launch(cx, core, provider, saved, ferrite_ui::keymap::Platform::Mac)
    }

    /// A launch with nothing saved under `platform`'s key table, as
    /// Ferrite binds it on that system.
    pub(super) fn open_on(
        cx: &mut TestAppContext,
        core: Cockpit,
        provider: &Fake,
        platform: ferrite_ui::keymap::Platform,
    ) -> Self {
        let saved = Preferences::ephemeral().dir;
        Self::launch(cx, core, provider, &saved, platform)
    }

    fn launch(
        cx: &mut TestAppContext,
        core: Cockpit,
        provider: &Fake,
        saved: &Path,
        platform: ferrite_ui::keymap::Platform,
    ) -> Self {
        bind_platform_keys(cx, platform);
        let (view, server, window) = Self::window(cx, core, saved);
        let mut operator = Self {
            cx: window,
            view,
            server,
            provider: provider.clone(),
            saved: saved.to_path_buf(),
        };
        operator.resize(1000., 700.);
        operator
    }

    fn window(
        cx: &mut TestAppContext,
        core: Cockpit,
        saved: &Path,
    ) -> (Entity<CockpitView>, Entity<Cockpit>, VisualTestContext) {
        std::fs::create_dir_all(saved).unwrap();
        let mut prefs = Preferences {
            dir: saved.to_path_buf(),
            ..Preferences::ephemeral()
        };
        // The operator's settings.json, read as launch reads it.
        if saved.join(ferrite_core::settings::Settings::FILE).exists() {
            prefs.settings = ferrite_core::settings::Settings::load(saved).unwrap();
        }
        let (view, cx) = add_cockpit_window(cx, |_, cx| {
            CockpitView::new_with_settings(core, Provider::Claude, prefs, cx)
        });
        let server = view.read_with(cx, |view, _| view.cockpit.clone());
        (view, server, VisualTestContext::from_window(cx.window_handle(), cx))
    }

    /// Quit and launch again on `core`: the window waits out its save, as
    /// the operator stops typing before they quit, and the next one opens
    /// on what this one left.
    pub(super) fn restart(&mut self, core: Cockpit, provider: &Fake) {
        self.pause();
        self.cx.update(|window, _| window.remove_window());
        self.cx.run_until_parked();
        let mut app = self.cx.cx.clone();
        let (view, server, window) = Self::window(&mut app, core, &self.saved);
        (self.view, self.server, self.cx, self.provider) = (view, server, window, provider.clone());
        self.resize(1000., 700.);
    }

    // What the operator does.

    pub(super) fn resize(&mut self, width: f32, height: f32) {
        self.cx.simulate_resize(gpui::size(px(width), px(height)));
        self.settle();
    }

    /// Type `text` where the keyboard is.
    pub(super) fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.settle();
    }

    /// Press `keys`, chords in the mac spelling, space between presses
    /// made in a row (`"cmd-enter cmd-enter"`).
    pub(super) fn press(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }

    /// Press and let go of `key`, as a keyboard sends it: what a control
    /// does on ⏎ or space it does on the let-go.
    pub(super) fn activate(&mut self, key: &str) {
        self.press(key);
        self.cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        self.settle();
    }

    /// Click the middle of what `id` names.
    #[track_caller]
    pub(super) fn click(&mut self, id: &str) {
        let at = self.bounds(id).center();
        self.cx.simulate_click(at, gpui::Modifiers::none());
        self.settle();
    }

    /// The middle of what `id` names, for a click that comes back to the
    /// same spot (`click_at`) whatever is drawn there by then.
    #[track_caller]
    pub(super) fn middle(&mut self, id: &str) -> gpui::Point<Pixels> {
        self.bounds(id).center()
    }

    /// Click at `at`.
    pub(super) fn click_at(&mut self, at: gpui::Point<Pixels>) {
        self.cx.simulate_click(at, gpui::Modifiers::none());
        self.settle();
    }

    /// Right-click the middle of what `id` names.
    #[track_caller]
    pub(super) fn right_click(&mut self, id: &str) {
        let at = self.bounds(id).center();
        self.cx.simulate_mouse_down(at, MouseButton::Right, gpui::Modifiers::none());
        self.cx.simulate_mouse_up(at, MouseButton::Right, gpui::Modifiers::none());
        self.settle();
    }

    /// Rest the pointer on the middle of what `id` names, still for a
    /// second: what waits on a resting pointer (a tooltip) has come.
    #[track_caller]
    pub(super) fn rest_on(&mut self, id: &str) {
        let at = self.bounds(id).center();
        self.cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        self.cx.simulate_mouse_move(at + gpui::point(px(1.), px(0.)), None, gpui::Modifiers::none());
        self.cx.executor().advance_clock(Duration::from_secs(1));
        self.cx.run_until_parked();
    }

    /// The provider says `event` on the first Session's stream.
    pub(super) fn hear(&mut self, event: SessionEvent) {
        self.hear_on(0, event);
    }

    /// The provider says `event` on the `stream`th Session started.
    pub(super) fn hear_on(&mut self, stream: usize, event: SessionEvent) {
        self.provider.streams.borrow()[stream].send(event).unwrap();
        self.settle();
    }

    /// From now on the forge says `pr` of the PR of the checkout at
    /// `checkout`'s branch: what the window reads next, it reads there.
    pub(super) fn forge_says(&mut self, checkout: &Path, pr: ferrite_reviewr::forge::PrView) {
        self.server
            .update(&mut self.cx, |server, _| server.fixture_forge(checkout.to_path_buf(), pr));
    }

    /// From now on the forge lists `list` for the repository of the
    /// checkout at `checkout`, filtered by `filter`.
    pub(super) fn forge_lists(
        &mut self,
        checkout: &Path,
        filter: ferrite_core::protocol::WirePrFilter,
        list: ferrite_core::protocol::ReviewPullRequests,
    ) {
        self.server
            .update(&mut self.cx, |server, _| server.fixture_pr_list(checkout.to_path_buf(), filter, list));
    }

    /// From now on each whole-PR read of the checkout at `checkout` waits
    /// at the forge until the test answers it (`waiting_reads`).
    pub(super) fn hold_reads(&mut self, checkout: &Path) {
        self.server
            .update(&mut self.cx, |server, _| server.fixture_hold_pr_reads(checkout.to_path_buf()));
    }

    /// The whole-PR reads waiting at the forge since the last look, oldest
    /// first.
    pub(super) fn waiting_reads(&mut self) -> Vec<ferrite_client::cockpit::HeldRead> {
        self.server.update(&mut self.cx, |server, _| server.take_held_reads())
    }

    /// How many times the forge was asked for a branch's PR, as the nav's
    /// label reads it, since the last look.
    pub(super) fn label_reads(&mut self) -> usize {
        self.server.update(&mut self.cx, |server, _| server.take_label_reads())
    }

    /// The Server's watcher says `fact` of `thread`'s PR watches (ADR
    /// 0046), as it saves them: the Thread's digest carries it to the
    /// window.
    pub(super) fn hear_watch(&mut self, thread: ThreadKey, fact: ferrite_core::pull_request::WatchFact) {
        self.server
            .update(&mut self.cx, |server, _| server.fixture_pr_watch(thread, fact));
        self.settle();
    }

    /// Let the window's beat come round and what it started finish.
    pub(super) fn settle(&mut self) {
        tick(&mut self.cx);
    }

    /// The operator stops for a couple of seconds: what waits on a pause
    /// in the typing (the drafts' save) is done.
    pub(super) fn pause(&mut self) {
        self.cx.executor().advance_clock(Duration::from_secs(2));
        self.cx.run_until_parked();
    }

    /// The operator waits `long`, doing nothing: what waits on time (a
    /// paced read) has come due.
    pub(super) fn wait(&mut self, long: Duration) {
        leap(&mut self.cx, long);
    }

    /// Click the open menu's row whose words are `words`.
    #[track_caller]
    pub(super) fn choose(&mut self, words: &str) {
        let rows = self.all("context-menu-row-");
        let row = rows
            .iter()
            .find(|row| self.text(row).first().map(String::as_str) == Some(words))
            .unwrap_or_else(|| panic!("no menu row reads {words:?}: {:?}", self.menu()))
            .clone();
        self.click(&row);
    }

    /// Wait until `done`, for work off the window's thread to land.
    #[track_caller]
    pub(super) fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        ferrite_core::doorbell::until("never happened", || {
            leap(&mut self.cx, super::super::user_commands::ENDED_POLL);
            done(self)
        });
    }

    // What the operator sees, and what reached the provider and the disk.

    /// Whether the last frame drew what `id` names.
    pub(super) fn shows(&mut self, id: &str) -> bool {
        ferrite_ui::testing::shows(&mut self.cx, id)
    }

    /// The lines of text drawn in what `id` names, one per drawn line.
    pub(super) fn text(&mut self, id: &str) -> Vec<String> {
        self.cx
            .update(|window, _| window.debug_text(id))
            .unwrap_or_else(|| panic!("nothing drawn as {id}"))
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// Every drawn id that starts `prefix`, sorted: rows and requests whose
    /// ids carry what a test cannot know ahead.
    pub(super) fn all(&mut self, prefix: &str) -> Vec<String> {
        let mut found: Vec<String> = self.cx.update(|window, _| {
            window
                .debug_selectors()
                .filter(|id| id.starts_with(prefix))
                .map(str::to_string)
                .collect()
        });
        found.sort();
        found
    }

    /// How many rows of a kind are drawn: ids `{prefix}0`, `{prefix}1`, …
    pub(super) fn count(&mut self, prefix: &str) -> usize {
        self.all(prefix)
            .iter()
            .filter(|id| id[prefix.len()..].bytes().all(|byte| byte.is_ascii_digit()))
            .count()
    }

    /// The open menu's rows, top to bottom, by their words (a row's key
    /// left off); empty while no menu is drawn.
    pub(super) fn menu(&mut self) -> Vec<String> {
        let prefix = "context-menu-row-";
        let mut rows: Vec<(usize, String)> = self
            .all(prefix)
            .into_iter()
            .filter_map(|id| id[prefix.len()..].parse().ok().map(|at: usize| (at, id)))
            .collect();
        rows.sort();
        rows.into_iter().map(|(_, id)| self.text(&id).remove(0)).collect()
    }

    /// What the shown Composer holds as typed, its drawn lines joined by
    /// newlines; empty when its placeholder shows.
    pub(super) fn draft(&mut self) -> String {
        let ghost = self
            .cx
            .update(|window, _| window.debug_text("prompt-placeholder"))
            .unwrap_or_default();
        self.text(COMPOSER)
            .into_iter()
            .filter(|line| !ghost.iter().any(|said| said.as_ref() == line.as_str()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The id of the innermost drawn thing that holds the keyboard.
    pub(super) fn focused(&mut self) -> Option<String> {
        self.cx.update(|window, _| window.focused_debug_selector())
    }

    /// What the system clipboard holds as text, as a paste would give it.
    pub(super) fn clipboard(&mut self) -> Option<String> {
        self.cx.update(|_, cx| cx.read_from_clipboard()).and_then(|item| item.text())
    }

    /// Every prompt the provider was sent, in order.
    pub(super) fn sent(&self) -> Vec<String> {
        self.provider.sent.borrow().clone()
    }

    /// Every Decision answer the provider was sent, with its Decision's id.
    pub(super) fn answered(&self) -> Vec<(String, DecisionAnswer)> {
        self.provider.answered.borrow().clone()
    }

    /// Where the window keeps what outlives it.
    pub(super) fn saved(&self) -> &Path {
        &self.saved
    }

    /// Whether `inner` is drawn wholly within `outer`.
    #[track_caller]
    pub(super) fn inside(&mut self, inner: &str, outer: &str) -> bool {
        let (inner, outer) = (self.bounds(inner), self.bounds(outer));
        inner.left() >= outer.left()
            && inner.top() >= outer.top()
            && inner.right() <= outer.right()
            && inner.bottom() <= outer.bottom()
    }

    /// How tall `id` is drawn, in pixels.
    #[track_caller]
    pub(super) fn height(&mut self, id: &str) -> f32 {
        f32::from(self.bounds(id).size.height)
    }

    /// Whether `lower` is drawn wholly under `upper`.
    #[track_caller]
    pub(super) fn below(&mut self, lower: &str, upper: &str) -> bool {
        self.bounds(lower).top() >= self.bounds(upper).bottom()
    }

    /// How far under `upper`'s bottom edge `lower`'s top is drawn, in
    /// pixels: negative where they overlap.
    #[track_caller]
    pub(super) fn gap_below(&mut self, lower: &str, upper: &str) -> f32 {
        f32::from(self.bounds(lower).top() - self.bounds(upper).bottom())
    }

    /// How far `a`'s left and right edges are drawn from `b`'s, in pixels.
    #[track_caller]
    pub(super) fn edge_offsets(&mut self, a: &str, b: &str) -> (f32, f32) {
        let (a, b) = (self.bounds(a), self.bounds(b));
        (f32::from(a.left() - b.left()), f32::from(a.right() - b.right()))
    }

    #[track_caller]
    fn bounds(&mut self, id: &str) -> Bounds<Pixels> {
        match self.cx.update(|window, _| window.debug_bounds(id)) {
            Some(bounds) => bounds,
            None => {
                let kin = id.rsplit_once('-').map_or(id, |(kind, _)| kind).to_string();
                panic!("nothing drawn as {id}; drawn like it: {:?}", self.all(&kin))
            }
        }
    }
}

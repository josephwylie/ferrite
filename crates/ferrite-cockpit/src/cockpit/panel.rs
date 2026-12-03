//! The right panel (SPEC §5.6, ADR 0039): one tabbed host for every side
//! Surface, after T3 Code's right panel. A fixed column on the frame, right
//! of the board and outside it, laid from the top of the title row to the
//! window's foot.
//!
//! Each Thread keeps its own ordered tabs (`surfaces`): Overview (the old
//! sections: Environment, Context, Connectors, Changes), Changes, Files, a
//! File (a preview: `preview.rs`), the Browser, a Terminal, a side chat, an
//! agent, background work, the branch's pull request (`pull_request.rs`). Every way in goes through one door,
//! `upsert_surface`, which brings a tab already open forward and adds one
//! otherwise; the body is one `match` on the active Surface
//! (`surface_body`). The head row (`strip.rs`) holds the tabs, the `+` menu
//! and maximize; with no tab shown the body is "Open a surface".
//!
//! When it shows (`panel_pane`): for the focused Pane, in every view, while
//! its Thread's Panel is open (`ThreadSurfaces::open`, which starts as
//! `Settings::panel_shown`, ⌥⌘B; anything opened in it opens it). A draft
//! has no Thread: its Panel shows for its preview alone, with no tabs. The
//! empty board has none. There are no other size rules: hidden, the board
//! takes its width; shown, the board gives it up, however narrow.
//!
//! Its width is one per Thread: the operator's, dragged from the column's
//! left edge, saved as dragged. It draws at least the shown kind's floor
//! (`floor_w`), which is the tool's and never saved, so a visit to Files
//! leaves an Overview as compact as it was; maximized, it takes all the
//! content area but `DOCK_THREAD_MIN_W` of the board. It slides open and
//! shut (`columns.rs`); a drag, a maximize and a floor change snap.
//!
//! The title bar keeps one tool, the Panel's toggle (`view_head`), at the
//! window's right edge; the head row ends short of it.

pub(in crate::cockpit) mod background;
mod changes;
pub(in crate::cockpit) mod overview;
mod persistence;
pub(crate) mod hunks;
pub(crate) mod preview;
pub(in crate::cockpit) mod pr_action;
pub(in crate::cockpit) mod pull_request;
mod sections;
mod strip;
pub(in crate::cockpit) mod controls;

use ferrite_prs::PrTab;
use super::surfaces::{Close, CloseSelection, Restart, SurfaceAction, SurfaceId, Surfaces, ThreadSurfaces};
use ferrite_core::Rehold;
use ferrite_ui::icons::{self, icon};
use super::*;

pub(crate) use controls::{PanelControl, PanelFocus, Semantics};
pub(crate) use strip::Opener;
#[cfg(test)]
pub(crate) use ferrite_ui::tab_scroll::tab_scroll_step;

/// The panel's own state on the cockpit.
pub(crate) struct Panel {
    pub(crate) surfaces: Surfaces,
    persistence: persistence::Persistence,
    pub(crate) working_sets: super::tools::WorkingSets,
    /// The head row's tabs' own horizontal scroll.
    pub(crate) tabs_scroll: ferrite_ui::tab_scroll::TabScroll,
    /// The window's width as of the last frame, what the floors and the
    /// maximized width are reckoned from.
    window_w: f32,
    /// The tab the last frame showed and when the operator moved to the
    /// one now shown: its body fades in from that instant
    /// (`ferrite_ui::motion::swap_since`), the outgoing one having gone
    /// at once.
    shown: Option<(ThreadKey, Option<SurfaceId>)>,
    picked: Option<std::time::Instant>,
    /// The Thread whose Panel's left edge is being dragged.
    resizing: Option<ThreadKey>,
    /// The tab pressed, until the button goes up.
    tab_press: Option<TabPress>,
    /// "Open a surface"'s highlighted row (`Opener::ALL`'s index).
    pub(crate) empty_highlight: usize,
    /// The Panel's row of stops, shared with each view that draws one.
    pub(crate) focus: std::rc::Rc<PanelFocus>,
    /// Every Thread's Overview: the Changes section's folds and hunks, the
    /// sections' scroll.
    pub(in crate::cockpit) overview: Entity<overview::OverviewView>,
    /// What the File Surface keeps of every Pane's preview: each File
    /// tab's document as last read, the scrolls, the find bar, the last
    /// press.
    pub(in crate::cockpit) file_surface: Entity<preview::FileSurfaceView>,
    /// Every Thread's side chat (`side_chat_view`), and which Threads are
    /// its forks.
    pub(in crate::cockpit) side_chat: Entity<ferrite_prs::side_chat::SideChatView>,
    /// "Open a surface": the Panel's default focus while no tab shows.
    pub(in crate::cockpit) empty_focus: FocusHandle,
    /// The Panel bodies that take keys of their own (the launcher, Files):
    /// while focus is anywhere inside, the focus pump leaves it be.
    pub(in crate::cockpit) keys: FocusHandle,
    /// The column while it slides shut, so the keyboard inside it can be
    /// found and taken back (`columns::closing_holds_focus`).
    pub(in crate::cockpit) closing_focus: FocusHandle,
    /// A view a test draws at the foot of the Panel, as a Surface's own
    /// view would be drawn.
    #[cfg(test)]
    pub(crate) test_child: Option<gpui::AnyView>,
    /// Threads this window deleted, for the next frame to forget. Deleting
    /// the last one leaves `known_threads` empty, which by itself reads as a
    /// Server not yet heard from.
    pub(in crate::cockpit) deleted: Vec<ThreadKey>,
}

impl Panel {
    /// The Panels as `dir`'s `panel.json` left them, keeping the Surfaces
    /// `resolves` still finds. A file that cannot be read is no Panels,
    /// written over at the next change: they are conveniences, never worth
    /// refusing to start for.
    pub(crate) fn load(
        dir: &std::path::Path,
        side_chat: Entity<ferrite_prs::side_chat::SideChatView>,
        cx: &mut gpui::App,
    ) -> Self {
        let surfaces = Surfaces::load(dir, |id| id.lifecycle().restart == Restart::Restore)
            .unwrap_or_else(|error| {
                ferrite_core::log!("the panel's tabs were not read: {error}");
                Surfaces::default()
            });
        Self::with_storage(surfaces, super::tools::WorkingSets::load(dir), Default::default(), side_chat, cx)
    }

    /// Hold the Panels of every machine `cockpit` holds, as its saved
    /// files name it (F-A8), and put away those of every machine it let go.
    /// The machines it holds again, for what else the window keeps by
    /// their Threads' keys.
    #[must_use]
    pub(crate) fn hold(&mut self, cockpit: &Cockpit) -> Vec<Rehold> {
        let gone: Vec<ferrite_core::MachineId> = self
            .surfaces
            .machines()
            .filter(|machine| !cockpit.machines().any(|held| held == *machine))
            .collect();
        for machine in gone {
            self.surfaces.let_go(machine);
        }
        let mut reheld = Vec::new();
        for machine in cockpit.machines() {
            if self.surfaces.machines().any(|held| held == machine) {
                continue;
            }
            let Some(saved_as) = cockpit.saved_as(machine).cloned() else {
                continue;
            };
            let reading = cockpit.registry(machine);
            reheld.extend(self.surfaces.hold(machine, saved_as, |thread| reading.key(thread)));
        }
        reheld
    }

    /// Every Thread `keep` refuses takes what the Panel kept of it: its
    /// Overview and its row's remembered stop.
    fn forget(&mut self, keep: impl Fn(ThreadKey) -> bool + Copy, cx: &mut gpui::App) {
        self.overview.update(cx, |overview, _| overview.retain_threads(keep));
        self.focus.retain_threads(keep);
    }

    /// How much of `thread`'s state the Panel holds beyond its tabs.
    #[cfg(test)]
    fn held_for_test(&self, thread: ThreadKey, cx: &gpui::App) -> usize {
        self.overview.read(cx).held_for_test(thread) + self.focus.held_for_test(thread)
    }

    fn with_storage(
        surfaces: Surfaces,
        working_sets: super::tools::WorkingSets,
        persistence: persistence::Persistence,
        side_chat: Entity<ferrite_prs::side_chat::SideChatView>,
        cx: &mut gpui::App,
    ) -> Self {
        Self {
            surfaces,
            persistence,
            working_sets,
            tabs_scroll: Default::default(),
            window_w: 0.,
            shown: None,
            picked: None,
            resizing: None,
            tab_press: None,
            empty_highlight: 0,
            focus: Default::default(),
            overview: cx.new(|_| overview::OverviewView::default()),
            file_surface: cx.new(|_| preview::FileSurfaceView::default()),
            side_chat,
            empty_focus: cx.focus_handle(),
            keys: cx.focus_handle(),
            closing_focus: cx.focus_handle(),
            #[cfg(test)]
            test_child: None,
            deleted: Vec::new(),
        }
    }
}

/// A tab under a held button: where the press began, and whether it has
/// moved far enough to be a drag.
struct TabPress {
    thread: ThreadKey,
    id: SurfaceId,
    x: f32,
    dragging: bool,
}

/// The least width the Panel shows `active` at, in a window `window` wide
/// beside a nav drawn `nav` wide (ADR 0039's floor per kind): a reading
/// width for a file, the browser or a pull request; most of the content
/// area for Files and Changes; `SIDE_PANEL_W` for the rest. Each with the
/// `CAPTION_ALLOWANCE`.
fn floor_w(active: Option<&SurfaceId>, window: f32, nav: f32) -> f32 {
    use ferrite_ui::theme::*;
    CAPTION_ALLOWANCE + match active {
        None
        | Some(
            SurfaceId::Overview
            | SurfaceId::Background
            | SurfaceId::Terminal(_)
            | SurfaceId::SideChat(_),
        ) => SIDE_PANEL_W,
        Some(SurfaceId::File(_) | SurfaceId::Browser | SurfaceId::PullRequest(_)) => {
            (window * PANEL_PREVIEW_SHARE).clamp(PANEL_PREVIEW_MIN_W, PANEL_PREVIEW_MAX_W)
        }
        Some(SurfaceId::Files | SurfaceId::Changes) => {
            ((window - nav).max(0.) * FILES_SHARE).max(FILES_MIN_W)
        }
    }
}

/// The least the Panel ever draws: the sections' floor.
pub(in crate::cockpit) fn least_w() -> f32 {
    ferrite_ui::theme::SIDE_PANEL_W + ferrite_ui::theme::CAPTION_ALLOWANCE
}

/// All the Panel can take: the content card (from the nav's edge, or the
/// window's pad with the nav folded, to the pad at the right) less the
/// thread's least.
fn most_w(window: f32, nav: f32) -> f32 {
    use ferrite_ui::theme::{DOCK_THREAD_MIN_W, WINDOW_PAD};
    (window - nav.max(WINDOW_PAD) - WINDOW_PAD - DOCK_THREAD_MIN_W).max(least_w())
}

/// How wide a Thread's Panel draws: maximized, all it can take; else its
/// width, at least its shown kind's floor, at most all it can take.
fn panel_w(state: &ThreadSurfaces, window: f32, nav: f32) -> f32 {
    let most = most_w(window, nav);
    if state.maximized {
        most
    } else {
        state.width.max(floor_w(state.active.as_ref(), window, nav)).min(most)
    }
}

impl CockpitView {
    /// The Pane whose panel shows this frame (see the module doc), if any:
    /// none while its Review holds the side of the content card.
    pub(super) fn panel_pane(&self, cx: &gpui::App) -> Option<usize> {
        let index = self.panel_candidate_index(cx)?;
        let pane = &self.panes[index];
        if pane.review.is_open() {
            return None;
        }
        match pane.thread() {
            Some(thread) => self.panel_open(thread),
            None => pane.read(cx).preview.is_open(),
        }
        .then_some(index)
    }

    /// The Thread whose panel shows this frame, if it shows for one.
    pub(super) fn panel_thread(&self, cx: &gpui::App) -> Option<ThreadKey> {
        let thread = self.panes[self.panel_pane(cx)?].thread()?;
        Some(thread)
    }

    /// The Pane the panel is for, shown or hidden: the focused Pane's, a
    /// Thread's or a draft's with a preview open. None on the empty board.
    pub(super) fn panel_candidate(&self, cx: &gpui::App) -> Option<PaneIdentity> {
        Some(self.panes[self.panel_candidate_index(cx)?].identity)
    }

    fn panel_candidate_index(&self, cx: &gpui::App) -> Option<usize> {
        // A Panel is its Thread's: the Factory in the board's place has none.
        if self.empty_board_shown(cx) || self.destination_shown() {
            return None;
        }
        let index = self.focused(cx);
        let pane = self.panes.get(index)?;
        (pane.thread().is_some() || pane.read(cx).preview.is_open()).then_some(index)
    }

    // ---------------------------------------------------------- surfaces

    /// Whether `thread`'s Panel is open: as it was left, or for a Thread
    /// never opened in this window, as the operator last set it.
    pub(super) fn panel_open(&self, thread: ThreadKey) -> bool {
        self.panel
            .surfaces
            .get(thread)
            .map_or(self.prefs.settings.panel_shown, |state| state.open)
    }

    /// The Surface `thread`'s Panel shows, open or not: a Thread never
    /// opened in this window shows its Overview.
    pub(crate) fn active_surface(&self, thread: ThreadKey) -> Option<SurfaceId> {
        match self.panel.surfaces.get(thread) {
            Some(state) => state.active.clone(),
            None => Some(SurfaceId::Overview),
        }
    }

    /// The Surface Pane `index`'s Panel shows this frame, if it shows one.
    pub(super) fn shown_surface(&self, index: usize, cx: &gpui::App) -> Option<SurfaceId> {
        let thread = self.panes.get(index)?.thread()?;
        (self.panel_pane(cx) == Some(index))
            .then(|| self.active_surface(thread))
            .flatten()
    }

    pub(super) fn apply_surface(&mut self, thread: ThreadKey, action: SurfaceAction) -> bool {
        // Shown, the panel takes the side of the content card back from
        // the Review (`beside.rs`).
        if matches!(action, SurfaceAction::Open(_) | SurfaceAction::Reopen | SurfaceAction::SetOpen(true)) {
            if let Some(index) = self.pane_for(thread) {
                self.panes[index].review.close();
            }
        }
        self.panel.surfaces.apply(thread, self.prefs.settings.panel_shown, action)
    }

    /// The one door (ADR 0039): show `id` in `thread`'s Panel, its tab
    /// brought forward if it has one, added at the end otherwise, the Panel
    /// opened. What the Surface needs (the Files tree, the Changes read) is
    /// made as it opens.
    pub(crate) fn upsert_surface(&mut self, thread: ThreadKey, id: SurfaceId, cx: &mut Context<Self>) {
        match &id {
            SurfaceId::Files => {
                if self.active_surface(thread) != Some(SurfaceId::Files) {
                    self.tools.files.update(cx, |files, cx| files.refresh(thread, cx));
                }
                self.ensure_files(thread, cx);
            }
            SurfaceId::Changes => self.ensure_diff(ferrite_tools::changes::Diff::Changes(thread), cx),
            SurfaceId::Overview => self.refresh_context(thread, cx),
            SurfaceId::PullRequest(number) => {
                self.read_pr_snapshot(ferrite_core::pull_request::PrTarget::thread(thread, *number), true, cx)
            }
            _ => {}
        }
        self.apply_surface(thread, SurfaceAction::Open(id));
        cx.notify();
    }

    /// The operator revision of `thread`'s Panel, which an agent reads
    /// before it asks to `reveal_surface`.
    pub(super) fn surface_revision(&self, thread: ThreadKey) -> u64 {
        self.panel.surfaces.get(thread).map_or(0, ThreadSurfaces::revision)
    }

    /// An agent's open (a page it opened): `id` shows, unless the operator
    /// has acted in the Panel since `seen`. Says whether it showed.
    pub(super) fn reveal_surface(&mut self, thread: ThreadKey, id: SurfaceId, seen: u64) -> bool {
        self.apply_surface(thread, SurfaceAction::Reveal { id, seen })
    }

    /// A tab pressed: its Surface shows.
    pub(super) fn activate_surface(&mut self, thread: ThreadKey, id: &SurfaceId, cx: &mut Context<Self>) {
        if *id == SurfaceId::Files {
            self.tools.files.update(cx, |files, cx| files.refresh(thread, cx));
        }
        self.apply_surface(thread, SurfaceAction::Activate(id.clone()));
        cx.notify();
    }

    /// A tab's ×, its middle click, its menu's `Close`: the tab goes, and
    /// what it held with it (a shell ends, a side chat's fork retires, a
    /// preview closes).
    pub(super) fn close_surface(&mut self, thread: ThreadKey, id: &SurfaceId, cx: &mut Context<Self>) {
        self.apply_surface(thread, SurfaceAction::Close(CloseSelection::One(id.clone())));
        self.release_surface(thread, id, cx);
        cx.notify();
    }

    /// Close the tabs of `thread` that `close` takes away, each as
    /// `close_surface` does.
    pub(super) fn close_surfaces(
        &mut self,
        thread: ThreadKey,
        close: CloseSelection,
        cx: &mut Context<Self>,
    ) {
        let before = self.panel.surfaces.get(thread)
            .map_or_else(|| vec![SurfaceId::Overview], |state| state.tabs.clone());
        self.apply_surface(thread, SurfaceAction::Close(close));
        let after = &self.panel.surfaces.get(thread).unwrap().tabs;
        let gone: Vec<_> = before.into_iter().filter(|id| !after.contains(id)).collect();
        for id in gone {
            self.release_surface(thread, &id, cx);
        }
        cx.notify();
    }

    /// What a closed tab held goes with it.
    fn release_surface(&mut self, thread: ThreadKey, id: &SurfaceId, cx: &mut Context<Self>) {
        match id {
            SurfaceId::Terminal(number) => {
                self.tools.terminals.update(cx, |terminals, cx| terminals.end(thread, *number, cx))
            }
            SurfaceId::SideChat(tab) => self.close_side_tab(thread, *tab, cx),
            SurfaceId::File(path) => self.close_preview_of(thread, path, cx),
            SurfaceId::Browser => self.close_preview_of(thread, std::path::Path::new(preview::BROWSER_PATH), cx),
            SurfaceId::Overview
            | SurfaceId::Changes
            | SurfaceId::Files
            | SurfaceId::Background
            | SurfaceId::PullRequest(_) => {}
        }
    }

    /// A Surface's resource went on its own (a shell exited, a fork was
    /// refused away): its tab goes, not to come back.
    pub(super) fn forget_surface(&mut self, thread: ThreadKey, id: &SurfaceId) {
        if self.panel.surfaces.get(thread).is_some_and(|state| state.tabs.contains(id)) {
            self.apply_surface(thread, SurfaceAction::Forget(id.clone()));
        }
    }

    /// Maximize, or back: `thread`'s Panel takes all the content area but
    /// the board's least.
    pub(super) fn toggle_panel_maximized(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.apply_surface(thread, SurfaceAction::ToggleMaximized);
        cx.notify();
    }

    /// A Thread deleted, here or by the Server, takes its Panel with it,
    /// releases what each tab held, as a closed tab does, and frees all
    /// else the window keeps by Thread: its Files, diffs and folds, its
    /// browser, its PR reads, its remembered stop, its background stops,
    /// its open agents, its facts and rules.
    fn forget_gone_threads(&mut self, cx: &mut Context<Self>) {
        let deleted = std::mem::take(&mut self.panel.deleted);
        let cockpit = self.cockpit.read(cx);
        let known = cockpit.known_threads();
        // A machine whose Server has not said which Threads it has
        // (`Cockpit::heard`) knows none: absence alone is no deletion then,
        // and it loses nothing (F-A5). A machine the window let go keeps
        // what it saved (`Panel::hold`), and the window forgets the rest.
        let held: std::collections::HashSet<ferrite_core::MachineId> = cockpit.machines().collect();
        let heard: std::collections::HashSet<ferrite_core::MachineId> = held
            .iter()
            .copied()
            .filter(|machine| cockpit.heard(*machine))
            .collect();
        let keep = |key: ThreadKey| {
            !deleted.contains(&key)
                && held.contains(&key.machine())
                && (!heard.contains(&key.machine()) || known.contains(&key))
        };
        for (thread, tabs) in self.panel.surfaces.retain(keep) {
            // Releasing a side chat deletes its fork, a Thread of its own.
            // Only a Thread this window deleted takes them with it: one
            // merely missing from the list is too thin a reason to delete
            // another.
            let side_chats_go = deleted.contains(&thread);
            for id in tabs {
                if side_chats_go || !matches!(id, SurfaceId::SideChat(_)) {
                    self.release_surface(thread, &id, cx);
                }
            }
        }
        self.tools.forget(keep, cx);
        self.panel.forget(keep, cx);
        self.pull_request.update(cx, |reader, _| reader.retain_threads(keep));
        self.background.update(cx, |background, _| background.retain_threads(keep));
        self.browsers.retain_threads(keep, cx);
        self.facts.retain_threads(keep);
        self.decisions.update(cx, |decisions, _| decisions.retain_threads(keep));
        if let Some(archive) = self.factory().map(|view| view.read(cx).archive().clone()) {
            archive.update(cx, |archive, _| archive.retain_threads(keep));
        }
        self.pr_reads.retain_threads(keep);
    }

    /// How much of `thread`'s state the window holds.
    #[cfg(test)]
    pub(crate) fn held_for_test(&self, thread: ThreadKey, cx: &gpui::App) -> usize {
        self.tools.held_for_test(thread, cx)
            + self.panel.held_for_test(thread, cx)
            + self.pull_request.read(cx).held_for_test(thread)
            + self.background.read(cx).held_for_test(thread)
            + self.browsers.held_for_test(thread, cx)
            + usize::from(self.facts.get(thread).is_some())
            + self.decisions.read(cx).rules().iter().filter(|rule| rule.thread == thread).count()
            + self
                .factory()
                .map_or(0, |view| {
                    let reading = view.read(cx).archive().read(cx).reading;
                    usize::from(reading.is_some_and(|(held, _)| held == thread))
                })
            + usize::from(self.pr_reads.holds(thread))
    }

    pub(super) fn pump_panel_persistence(&mut self, cx: &mut Context<Self>) {
        self.forget_gone_threads(cx);
        self.sync_working_sets(cx);
        self.panel.persistence.pump(
            &self.prefs.dir,
            &self.panel.surfaces,
            &self.panel.working_sets,
            cx.background_executor().now(),
        );
    }

    pub(super) fn flush_panel_persistence(&mut self, cx: &gpui::App) {
        self.sync_working_sets(cx);
        if let Err(error) = self.panel.persistence.flush(
            &self.prefs.dir,
            &self.panel.surfaces,
            &self.panel.working_sets,
        ) {
            ferrite_core::log!("the Panel was not saved on quit: {error}");
        }
    }

    /// Note a move from one tab to another of the same Thread's open
    /// Panel. A document's preview fades itself, so a pick of or from
    /// one starts none here, nor does the Panel opening or another
    /// Thread's coming up. Keys held for a body that is leaving, with none
    /// of the new tab's own to take them, go back to the conversation.
    /// Whichever way a tab comes to show, the strip scrolls it into view.
    fn tend_tab_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self
            .panel_thread(cx)
            .map(|thread| (thread, self.active_surface(thread)));
        if shown == self.panel.shown {
            return;
        }
        if let Some((thread, Some(id))) = &shown {
            let state = self.panel.surfaces.get(*thread);
            if let Some(at) = state.and_then(|state| state.tabs.iter().position(|tab| tab == id)) {
                self.panel.tabs_scroll.reveal(at);
            }
        }
        let previewed = |id: &Option<SurfaceId>| {
            matches!(id, Some(SurfaceId::File(_) | SurfaceId::Browser))
        };
        self.panel.picked = match (&self.panel.shown, &shown) {
            (Some((was, before)), Some((now, after)))
                if was == now && !previewed(before) && !previewed(after) =>
            {
                Some(cx.background_executor().now())
            }
            _ => None,
        };
        let keyed = matches!(&shown, Some((_, tab)) if reads_panel_keys(tab.as_ref()));
        if !keyed && self.panel_keys_held(window, cx) {
            self.leave_panel(window, cx);
        }
        self.panel.shown = shown;
    }

    /// Once per frame, before anything measures the board: tend the
    /// previews (`tend_previews`), disarm a Merge no longer in view, read
    /// the diff of the PRs' open PR once Code shows, give the shown
    /// Surface what it needs to draw (a PR tab on Code, its diff).
    pub(super) fn tend_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tend_previews(window, cx);
        if let Some(thread) = self.panel_thread(cx) {
            self.tools.files
                .update(cx, |files, _| files.tend_prose_find(thread, window));
        }
        let shown = self.shown_pr(cx);
        self.pull_request.update(cx, |reader, _| reader.disarm_unless(shown));
        let board = self.prs.read(cx).open();
        if let Some((target, PrTab::Code)) = board {
            self.ensure_diff(ferrite_tools::changes::Diff::PullRequest(target), cx);
        }
        self.panel.window_w = f32::from(window.viewport_size().width);
        self.tend_tab_pick(window, cx);
        if let Some(thread) = self.panel_thread(cx) {
            let active = self.active_surface(thread);
            match active {
                Some(SurfaceId::Files) => {
                    self.ensure_files(thread, cx);
                }
                Some(SurfaceId::Changes) => self.ensure_diff(ferrite_tools::changes::Diff::Changes(thread), cx),
                Some(SurfaceId::PullRequest(number)) => {
                    let target = ferrite_core::pull_request::PrTarget::thread(thread, number);
                    self.read_pr_snapshot(target, false, cx);
                    let tab = self.panel.surfaces.get(thread).map(|state| state.pr_tab(number));
                    if tab == Some(PrTab::Code) {
                        self.ensure_diff(ferrite_tools::changes::Diff::PullRequest(target), cx);
                    }
                }
                _ => {}
            }
        }
    }

    /// How wide the panel of Pane `index` rests: its Thread's width, a
    /// draft's preview's reading width.
    pub(super) fn panel_rest_w(&self, index: usize) -> f32 {
        let window = self.panel.window_w;
        let nav = self.nav_rest_w();
        match self.panes[index].thread() {
            Some(thread) => match self.panel.surfaces.get(thread) {
                Some(state) => panel_w(state, window, nav),
                None => floor_w(Some(&SurfaceId::Overview), window, nav).min(most_w(window, nav)),
            },
            None => floor_w(Some(&SurfaceId::Browser), window, nav).min(most_w(window, nav)),
        }
    }

    /// How wide the panel ends up: its rest width while it shows or opens,
    /// none while it is hidden or sliding shut.
    pub(super) fn panel_target_w(&self, cx: &gpui::App) -> f32 {
        self.panel_pane(cx)
            .map_or(0., |index| self.panel_rest_w(index))
    }

    /// ⌥⌘B, the View menu, the palette and the title bar's toggle: show or
    /// hide the panel, saved.
    pub(super) fn toggle_panel(&mut self, _: &TogglePanel, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_panel_now(cx);
    }

    /// The focused Thread's Panel opens or shuts, its tabs kept as they
    /// are, and the operator's choice is what a Thread's Panel next starts
    /// as. A draft's Panel, shown for its preview alone, puts the preview
    /// away. Showing asks the Thread's Session for a fresh context reading.
    /// With the Review open, the panel shows in its place.
    pub(super) fn toggle_panel_now(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.panel_candidate(cx) else {
            return;
        };
        let shown = match owner.thread() {
            Some(thread) => {
                let reviewing = self.pane_for(thread).is_some_and(|index| self.panes[index].review.is_open());
                let shown = reviewing || !self.panel_open(thread);
                self.apply_surface(thread, SurfaceAction::SetOpen(shown));
                if shown {
                    self.refresh_context(thread, cx);
                }
                shown
            }
            None => {
                if let Some(index) = self.index_of(owner) {
                    self.panes[index].read(cx).preview.close();
                }
                false
            }
        };
        if self.prefs.settings.panel_shown != shown {
            self.change_settings(|settings| settings.panel_shown = shown, cx);
        }
        cx.notify();
    }

    /// The panel's Overview for `thread`, its Panel opened if it was shut
    /// (the Connectors menu, a scene).
    pub(crate) fn open_panel(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.upsert_surface(thread, SurfaceId::Overview, cx);
    }

    /// Ask `thread`'s Session to report its context afresh, when it can.
    pub(super) fn refresh_context(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let Some(open) = self.cockpit.read(cx).thread(thread) else {
            return;
        };
        if open.supports_control(ferrite_core::ControlKind::RefreshContext) {
            let generation = open.generation();
            self.run_session_control(
                thread,
                generation,
                ferrite_core::SessionControl::RefreshContext,
                cx,
            );
        }
    }

    /// A press on the column's left edge: the drag that follows sets the
    /// Thread's width.
    fn begin_panel_resize(&mut self, thread: ThreadKey, cx: &gpui::App) {
        self.land_panel(cx);
        self.panel.resizing = Some(thread);
    }

    /// A press on a tab: a drag past `S3` that follows moves
    /// it; less is still a click.
    pub(super) fn press_surface_tab(&mut self, thread: ThreadKey, id: SurfaceId, x: f32) {
        self.panel.tab_press = Some(TabPress {
            thread,
            id,
            x,
            dragging: false,
        });
    }

    /// The pointer moved (the root's every move): with the edge held the
    /// Panel's width follows it, between the sections' width and all it
    /// can take (a tool's floor widens what is drawn, not what is chosen);
    /// with a tab held, past the drag distance, the tab drags.
    pub(super) fn panel_pointer_moved(&mut self, position: Point<Pixels>, dragging: bool, cx: &mut Context<Self>) {
        if !dragging {
            self.panel.resizing = None;
            self.panel.tab_press = None;
            return;
        }
        if let Some(press) = &mut self.panel.tab_press {
            if (f32::from(position.x) - press.x).abs() >= ferrite_ui::theme::S3 {
                press.dragging = true;
            }
        }
        let Some(thread) = self.panel.resizing else {
            return;
        };
        let window = self.panel.window_w;
        let nav = self.nav_rest_w();
        // The column ends on the content card's edge, the window's pad in.
        let right = window - ferrite_ui::theme::WINDOW_PAD;
        let width = (right - f32::from(position.x)).clamp(least_w(), most_w(window, nav));
        self.apply_surface(thread, SurfaceAction::Resize(width));
        cx.notify();
    }

    /// A release on tab `at` of `thread`: a tab dragged there moves there.
    pub(super) fn drop_surface_tab(&mut self, thread: ThreadKey, at: usize, cx: &mut Context<Self>) {
        let Some(press) = self.panel.tab_press.take() else {
            return;
        };
        if press.dragging && press.thread == thread {
            self.apply_surface(thread, SurfaceAction::Move { id: press.id, index: at });
            cx.notify();
        }
    }

    /// The button let go anywhere: no edge or tab is held.
    pub(super) fn panel_pointer_released(&mut self, _: Point<Pixels>, cx: &mut Context<Self>) {
        if self.panel.resizing.take().is_some() | self.panel.tab_press.take().is_some() {
            cx.notify();
        }
    }

    // ------------------------------------------------------------ drawing

    /// The panel's column, while it shows: the content card's last child
    /// (the prototype's `.panel`), as wide as its slide has it, with a
    /// `LINE` hairline at its left. Its face keeps its rest width, pinned
    /// to the card's right edge and clipped as it slides. Its tabs take
    /// their presses; the gaps between them drag the window.
    pub(super) fn panel_element(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use ferrite_ui::theme::*;
        let index = self.panel_drawn_pane(cx);
        let owner = index.map(|index| self.panes[index].identity);
        let thread = owner
            .and_then(|owner| owner.thread())
            ;
        self.panel.focus.begin(thread, window, cx);
        self.register_prs_stops(cx);
        let (index, owner) = (index?, owner?);
        let sliding_out = self.panel_pane(cx).is_none();
        let column = div()
            .size_full()
            .flex()
            .flex_col()
            .font_family(FONT_UI)
            .text_size(px(T_MD))
            .line_height(px(LH_LG))
            .text_color(rgb(TEXT))
            .whitespace_nowrap();
        let column = match thread {
            Some(thread) => {
                let active = self.active_surface(thread);
                let head = self.surface_head(thread, cx);
                let body = self.surface_body(owner, thread, active, window, cx);
                column.child(head).child(body)
            }
            // A draft's preview, alone: no Thread, no tabs.
            None => column.child(div().h(px(HEAD)).flex_shrink_0()).child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .px(px(S6))
                    .pb(px(S4))
                    .child(self.panel_preview(owner, cx)),
            ),
        };
        #[cfg(test)]
        let column = column.children(self.panel.test_child.clone());
        let edge = thread.map(|thread| {
            div()
                .id("panel-edge")
                .debug_selector(|| "panel-edge".into())
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(S2))
                .occlude()
                .cursor(gpui::CursorStyle::ResizeLeftRight)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        view.begin_panel_resize(thread, cx);
                        cx.notify();
                    }),
                )
        });
        let drawn = self.panel_column_w(cx);
        Some(
            div()
                .debug_selector(|| "panel".into())
                .relative()
                .flex_shrink_0()
                .w(px(drawn))
                .overflow_hidden()
                .when(drawn > 0., |panel| panel.border_l(px(HAIRLINE_W)).border_color(LINE))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .w(px(self.panel_rest_w(index)))
                        .child(column),
                )
                .children(edge)
                .when(sliding_out, |panel| {
                    panel
                        .track_focus(&self.panel.closing_focus)
                        .child(super::columns::veil())
                })
                .into_any_element(),
        )
    }

    /// The body under the head: one `match` on the shown Surface (T3's
    /// `RightPanelSurfaceContent`). Each Surface brings only its body and,
    /// where it has one, its own row of tools.
    fn surface_body(
        &self,
        owner: PaneIdentity,
        thread: ThreadKey,
        active: Option<SurfaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use ferrite_ui::theme::*;
        let padded = |body: AnyElement| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .px(px(S6))
                .pb(px(S4))
                .child(body)
                .into_any_element()
        };
        let filled = |body: AnyElement| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(body)
                .into_any_element()
        };
        let keyed = |body: AnyElement| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .track_focus(&self.panel.keys)
                .child(body)
                .into_any_element()
        };
        let takes_keys = reads_panel_keys(active.as_ref());
        let body = match active {
            None => self.surface_empty(thread, cx),
            Some(SurfaceId::Overview) => {
                let scroll = self.panel.overview.update(cx, |overview, _| overview.scroll(thread));
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .pl(px(S6))
                    .pr(px(S6))
                    .pb(px(S4))
                    .child(panel_body(self.overview_sections(thread, window, cx), &scroll))
                    .into_any_element()
            }
            Some(SurfaceId::Background) => {
                let scroll = self.panel.overview.update(cx, |overview, _| overview.scroll(thread));
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .pl(px(S6))
                    .pr(px(S6))
                    .pb(px(S4))
                    .child(panel_body(
                        self.background_inputs(thread, true, cx)
                            .map(|inputs| self.background.update(cx, |background, cx| background.pane(&inputs, cx)))
                            .unwrap_or_else(div)
                            .into_any_element(),
                        &scroll,
                    ))
                    .into_any_element()
            }
            Some(SurfaceId::File(_) | SurfaceId::Browser) => padded(self.panel_preview(owner, cx)),
            Some(SurfaceId::Files) => {
                self.register_files_stops(thread, cx);
                self.tools.files.clone().into_any_element()
            }
            Some(SurfaceId::Changes) => filled(self.changes_pane(ferrite_tools::changes::Diff::Changes(thread), cx).into_any_element()),
            Some(SurfaceId::Terminal(_)) => filled(self.tools.terminals.clone().into_any_element()),
            Some(SurfaceId::SideChat(_)) => filled(self.panel.side_chat.clone().into_any_element()),
            Some(SurfaceId::PullRequest(_)) => {
                self.register_pr_stops(cx);
                filled(self.pull_request.clone().into_any_element())
            }
        };
        let body = if takes_keys { keyed(body) } else { body };
        ferrite_ui::motion::swap_since(
            self.panel.picked,
            div().flex().flex_col().flex_1().min_h_0().min_w_0().child(body),
        )
        .into_any_element()
    }
}

/// Whether `tab`'s body takes the Panel's keys (`Panel::keys`): the empty
/// Panel and Files read them, every other tab's body has its own.
fn reads_panel_keys(tab: Option<&SurfaceId>) -> bool {
    matches!(tab, None | Some(SurfaceId::Files))
}

/// How far in from the window's right edge a head's content ends at the
/// window's edge: the panel's own padding, or on Windows just left of the
/// caption buttons.
pub(super) fn tools_inset() -> f32 {
    ferrite_ui::theme::S6 + ferrite_ui::theme::CAPTION_ALLOWANCE
}

/// A section's head, the prototype's `.gh`: its name `ROW` high in
/// `T_MD` `W_LABEL` `TEXT_3` on the content edge — Environment's, Changes'
/// and Context's alike; Connectors' folds (`sections::connectors`).
pub(super) fn panel_section_head(selector: &'static str, name: &'static str) -> Div {
    use ferrite_ui::theme::*;
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(ROW))
        .px(px(PANEL_ROW_ICON_X))
        .text_size(px(T_MD))
        .font_weight(W_LABEL)
        .text_color(rgb(TEXT_3))
        .child(name)
}

/// The sections' scroll, under the head, on the Thread's own `scroll`, its
/// overlay thumb in the column's right padding (`S2`)
/// beside the rows rather than over them.
fn panel_body(body: AnyElement, scroll: &ScrollHandle) -> Div {
    use ferrite_ui::theme::{S6, S2};
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .id("panel-body")
                .debug_selector(|| "panel-body".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .child(body),
        )
        .child(
            ferrite_ui::components::scrollbar_layer()
                .right(px(-S6))
                .child(
                    ferrite_ui::components::scrollbar_bar("panel-scrollbar", scroll)
                        .gutter(px(S6), px(S2)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_ui::theme::*;

    fn showing(active: SurfaceId, width: f32) -> ThreadSurfaces {
        let mut state = ThreadSurfaces::new(true);
        state.upsert(active);
        state.width = width;
        state
    }

    /// Each kind has its floor; a wider width stands.
    #[test]
    fn the_panel_is_never_under_its_kinds_floor() {
        let window = 1900.;
        let nav = SIDEBAR_W;
        let extra = CAPTION_ALLOWANCE;
        assert_eq!(panel_w(&showing(SurfaceId::Overview, 0.), window, nav), least_w());
        assert_eq!(panel_w(&showing(SurfaceId::Terminal(1), 0.), window, nav), SIDE_PANEL_W + extra);
        assert_eq!(
            panel_w(&showing(SurfaceId::File("a".into()), 0.), window, nav),
            (window * PANEL_PREVIEW_SHARE).clamp(PANEL_PREVIEW_MIN_W, PANEL_PREVIEW_MAX_W) + extra
        );
        let files = panel_w(&showing(SurfaceId::Files, 0.), window, nav);
        assert!((files - 0.6 * (window - SIDEBAR_W) - extra).abs() < 1., "{files}");
        let folded = panel_w(&showing(SurfaceId::Files, 0.), window, 0.);
        assert!((folded - 0.6 * window - extra).abs() < 1., "{folded}");
        assert_eq!(panel_w(&showing(SurfaceId::Overview, 600.), window, nav), 600.);
    }

    /// The content card ends a window's pad from the right edge, and starts
    /// one from the left with the nav folded.
    #[test]
    fn maximized_leaves_the_board_its_least() {
        use ferrite_ui::theme::WINDOW_PAD;
        let window = 1900.;
        let most = window - SIDEBAR_W - WINDOW_PAD - DOCK_THREAD_MIN_W;
        let mut state = showing(SurfaceId::Overview, 0.);
        state.maximized = true;
        assert_eq!(panel_w(&state, window, SIDEBAR_W), most);
        assert_eq!(panel_w(&state, 1440., 0.), 1440. - 2. * WINDOW_PAD - DOCK_THREAD_MIN_W);
        state.maximized = false;
        state.width = 5000.;
        assert_eq!(panel_w(&state, window, SIDEBAR_W), most);
    }
}

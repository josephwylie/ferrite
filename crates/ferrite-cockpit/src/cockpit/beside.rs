//! What opens beside a Pane (F-15): a review of the Thread's changes (ADR
//! 0021), in the Review's column. A file, an image or a command's output
//! opens in the Panel instead (`panel/preview.rs`).
//!
//! The Review's column is the prototype's `.reader`: a column of the
//! content card beside the pane column (`columns::content_card`), as the
//! side panel is, its head level with the view head, `SUNKEN`, with a
//! `LINE` hairline at its left. It takes `READER_SHARE` of the card (the
//! prototype's 1.1 : 1 against the pane column) until its left edge is
//! dragged, which keeps the share for the session. It holds the focused
//! Pane's review, and the panel gives way while it is open: showing the
//! panel closes the review. It slides as the side panel does
//! (`columns::tend_columns`): its face laid out at its width at rest,
//! pinned to the card's right edge and clipped as the column grows, so its
//! text never re-wraps; closing, the keyboard is the Pane's at once and
//! the review stays drawn until the column has slid shut. Escape in it,
//! its ×, or ⌘W while it holds focus closes it. A review is a Thread's — a
//! draft has none.
//!
//! A review reads here, where the checkout is — by the Server that owns
//! the Thread, or off the UI thread when this window runs its agents
//! itself — with the vendored review core (`Cockpit::review_diff`,
//! `review_commits`, `search_repo`, `read_review_file`,
//! `review_pull_request`, `review_files`, `review_bases`,
//! `pick_review_base`). Picking another scope, a commit, a search's file,
//! the pull request, every file or a base comes back here to be read.

use super::*;
use ferrite_pane::diff::DiffFile;
use ferrite_review::{
    BasePicked, BasesAsked, CloseAsked, CommitPicked, FileOpened, FilesAsked, MenuAsked, PrAsked,
    ReviewView, ScopePicked, Searched,
};
use ferrite_reviewr::ferrite::Read;
use ferrite_reviewr::model::{CommitPick, Scope};

/// A Pane's Review: open in the Review's column, or sliding shut.
pub(crate) struct ReviewSlot {
    open: Option<OpenReview>,
    /// The review just closed, still drawn while its column slides shut;
    /// the cockpit lets it go when the slide ends (`let_go`).
    closing: Option<OpenReview>,
    /// Tracked by the column, so ⌘W in it closes the review rather than
    /// its Pane.
    focus: FocusHandle,
}

#[derive(Clone)]
struct OpenReview {
    view: Entity<ReviewView>,
}

impl ReviewSlot {
    pub(crate) fn new(cx: &mut gpui::App) -> Self {
        Self {
            open: None,
            closing: None,
            focus: cx.focus_handle(),
        }
    }

    /// The review open in the slot.
    pub(crate) fn review(&self) -> Option<Entity<ReviewView>> {
        self.open.as_ref().map(|open| open.view.clone())
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Show `view` in the slot.
    pub(crate) fn show(&mut self, view: Entity<ReviewView>) {
        self.open = Some(OpenReview { view });
        self.closing = None;
    }

    /// What the column draws: the open review, else the one sliding shut.
    fn shown(&self) -> Option<&OpenReview> {
        self.open.as_ref().or(self.closing.as_ref())
    }

    /// Close it: closed at once, the keyboard the Pane's, while it stays
    /// drawn until its column has slid shut.
    pub(super) fn close(&mut self) {
        if let Some(open) = self.open.take() {
            self.closing = Some(open);
        }
    }

    /// The column has slid shut: stop holding the review.
    pub(super) fn let_go(&mut self) {
        self.closing = None;
    }

    /// Whether the review (or anything in it) holds the keyboard.
    pub(crate) fn focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.is_open() && self.focus.contains_focused(window, cx)
    }

    /// Whether something inside the open review holds the keyboard — its
    /// text, a field — rather than the column itself, taking focus on a
    /// click that hands it back to the Pane.
    pub(crate) fn inner_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.focused(window, cx) && !self.focus.is_focused(window)
    }

    /// Whether the review sliding shut still holds the keyboard.
    pub(super) fn closing_holds(&self, window: &Window, cx: &gpui::App) -> bool {
        !self.is_open() && self.focus.contains_focused(window, cx)
    }

    /// The keyboard focus the open review holds (a comment field's too),
    /// kept from its first frame.
    pub(crate) fn held_focus(&self, window: &Window, cx: &gpui::App) -> Option<FocusHandle> {
        self.review()?.read(cx).held_focus(window, cx)
    }
}

/// The Review's column as the operator sized it, for the session.
#[derive(Default)]
pub(crate) struct ReviewColumn {
    /// Its share of the content card, once its edge was dragged.
    share: Option<f32>,
    /// Its left edge is held.
    resizing: bool,
    /// The window's width as this frame draws it.
    window_w: f32,
}

/// The least and most of the content card a dragged edge leaves the
/// Review: neither column is squeezed out.
const SHARE_LIMITS: (f32, f32) = (0.22, 0.78);

/// What `open_beside` opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Beside {
    /// The focused Thread's changes, at a scope.
    Review(Scope),
}

impl CockpitView {
    /// Open something beside the focused Pane (see the module doc).
    pub(crate) fn open_beside(
        &mut self,
        beside: Beside,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match beside {
            Beside::Review(scope) => self.open_review(scope, window, cx),
        }
    }

    /// The review beside the focused Pane, at `scope`, holding the
    /// keyboard. A review already open there switches scope (and reads it
    /// afresh) rather than opening another.
    fn open_review(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.panes.get(self.board_pane(cx)) else {
            return;
        };
        let Some(thread) = pane
            .thread()
            .filter(|thread| self.thread_path(*thread, cx).is_some())
        else {
            return;
        };
        let review = pane.review.review().unwrap_or_else(|| {
            let composer = pane.read(cx).composer.clone();
            let reading = self.prefs.settings.reading_size;
            let review = cx.new(|cx| ReviewView::new(composer, scope, reading, cx));
            cx.subscribe(&review, move |view, review, ScopePicked(scope), cx| {
                view.read_review(thread, review, *scope, cx)
            })
            .detach();
            cx.subscribe(&review, move |view, review, CommitPicked(commit), cx| {
                view.read_commit(thread, review, commit.clone(), cx)
            })
            .detach();
            cx.subscribe(&review, move |view, review, Searched(query), cx| {
                view.search_review(thread, review, query.clone(), cx)
            })
            .detach();
            cx.subscribe(&review, move |view, review, FileOpened { path }, cx| {
                view.read_review_file(thread, review, path.clone(), cx)
            })
            .detach();
            cx.subscribe(&review, move |view, review, _: &PrAsked, cx| {
                view.read_pull_request(thread, review, cx)
            })
            .detach();
            cx.subscribe(&review, move |view, review, _: &FilesAsked, cx| {
                view.read_review_files(thread, review, cx)
            })
            .detach();
            cx.subscribe(&review, move |view, review, _: &BasesAsked, cx| {
                view.read_review_bases(thread, review, cx)
            })
            .detach();
            cx.subscribe(&review, move |view, review, BasePicked(base), cx| {
                view.pick_review_base(thread, review, base.clone(), cx)
            })
            .detach();
            cx.subscribe(&review, move |view, _, MenuAsked { at, line }, cx| {
                let target = MenuTarget::Review {
                    thread,
                    line: *line,
                };
                view.open_context_menu(target, *at, cx)
            })
            .detach();
            cx.subscribe(&review, move |view, _, _: &CloseAsked, cx| {
                if let Some(index) = view.pane_for(thread) {
                    view.close_review(index, cx);
                }
            })
            .detach();
            review
        });
        let index = self.board_pane(cx);
        let Some(pane) = self.panes.get_mut(index) else {
            return;
        };
        pane.review.show(review.clone());
        window.focus(&review.focus_handle(cx), cx);
        review.update(cx, |review, cx| review.pick_scope(scope, cx));
        cx.notify();
    }

    /// The review open beside `thread`'s Pane, if one is.
    pub(super) fn review_of(&self, thread: ThreadKey) -> Option<Entity<ReviewView>> {
        self.panes.get(self.pane_for(thread)?)?.review.review()
    }

    /// Read `scope` for `thread` into `review`, where the checkout is — by
    /// the Server, which on a machine reads the machine's — landing later.
    /// A read that lands after the operator moved on is dropped.
    fn read_review(
        &mut self,
        thread: ThreadKey,
        review: Entity<ReviewView>,
        scope: Scope,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.thread_path(thread, cx) else {
            return;
        };
        let read = match scope {
            Scope::Commits => {
                let commits = self.cockpit.update(cx, |cockpit, _| cockpit.review_commits(thread.machine(), &workspace));
                land(
                    review,
                    commits,
                    cx,
                    move |review| review.scope() == scope && review.commit().is_none(),
                    |review, commits, cx| review.show_commits(commits, cx),
                    ReviewView::fail,
                );
                return;
            }
            Scope::Uncommitted => Read::Uncommitted,
            Scope::Branch => Read::Branch,
            Scope::LastTurn => Read::LastTurn,
        };
        let files = self.cockpit.update(cx, |cockpit, _| cockpit.review_diff(thread.machine(), &workspace, read));
        land_built(
            review,
            files,
            cx,
            built,
            move |review| review.scope() == scope,
            move |review, files, cx| review.show(scope, files, cx),
            ReviewView::fail,
        );
    }

    /// Read the diff of `pick`, commits listed in the commits scope.
    fn read_commit(
        &mut self,
        thread: ThreadKey,
        review: Entity<ReviewView>,
        pick: CommitPick,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.thread_path(thread, cx) else {
            return;
        };
        let files = self
            .cockpit
            .update(cx, |cockpit, _| cockpit.review_diff(thread.machine(), &workspace, Read::Commits(pick.clone())));
        land_built(
            review,
            files,
            cx,
            built,
            move |review| review.commit() == Some(&pick),
            |review, files, cx| review.show(Scope::Commits, files, cx),
            ReviewView::fail,
        );
    }

    /// Search the checkout for `query`; its answer lands while the field
    /// still reads it.
    fn search_review(
        &mut self,
        thread: ThreadKey,
        review: Entity<ReviewView>,
        query: String,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.thread_path(thread, cx) else {
            return;
        };
        let found = self.cockpit.update(cx, |cockpit, _| cockpit.search_repo(thread.machine(), &workspace, &query));
        let (shown, failed) = (query.clone(), query.clone());
        land(
            review,
            found,
            cx,
            ReviewView::searching,
            move |review, results, cx| review.show_found(&shown, Ok(results), cx),
            move |review, error, cx| review.show_found(&failed, Err(error), cx),
        );
    }

    /// Read file `path` of the checkout for the review's file view.
    fn read_review_file(
        &mut self,
        thread: ThreadKey,
        review: Entity<ReviewView>,
        path: String,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.thread_path(thread, cx) else {
            return;
        };
        let text = self.cockpit.update(cx, |cockpit, _| cockpit.read_review_file(thread.machine(), &workspace, &path));
        let opened = path.clone();
        land(
            review,
            text,
            cx,
            move |review| review.file_open() == Some(opened.as_str()),
            move |review, text, cx| review.show_file(&path, text, cx),
            ReviewView::fail,
        );
    }

    /// Read the pull request of the branch checked out for `thread`.
    fn read_pull_request(
        &mut self,
        thread: ThreadKey,
        review: Entity<ReviewView>,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.thread_path(thread, cx) else {
            return;
        };
        let pr = self.cockpit.update(cx, |cockpit, _| cockpit.review_pull_request(thread.machine(), &workspace, None, None));
        land(
            review,
            pr,
            cx,
            ReviewView::pr_open,
            |review, pr, cx| review.show_pr(pr, cx),
            ReviewView::fail,
        );
    }

    /// Read every file of the checkout for the review's all-files list.
    fn read_review_files(
        &mut self,
        thread: ThreadKey,
        review: Entity<ReviewView>,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.thread_path(thread, cx) else {
            return;
        };
        let files = self.cockpit.update(cx, |cockpit, _| cockpit.review_files(thread.machine(), &workspace));
        land(
            review,
            files,
            cx,
            ReviewView::tree_open,
            |review, files, cx| review.show_tree(Ok(files), cx),
            |review, error, cx| review.show_tree(Err(error), cx),
        );
    }

    /// Read the bases the branch scope can read against, for the picker.
    fn read_review_bases(
        &mut self,
        thread: ThreadKey,
        review: Entity<ReviewView>,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.thread_path(thread, cx) else {
            return;
        };
        let bases = self.cockpit.update(cx, |cockpit, _| cockpit.review_bases(thread.machine(), &workspace));
        land(
            review,
            bases,
            cx,
            ReviewView::bases_open,
            |review, bases, cx| review.show_bases(Ok(bases), cx),
            |review, error, cx| review.show_bases(Err(error), cx),
        );
    }

    /// Make `base` the branch scope's base, then read the branch over it.
    fn pick_review_base(
        &mut self,
        thread: ThreadKey,
        review: Entity<ReviewView>,
        base: String,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.thread_path(thread, cx) else {
            return;
        };
        let picked = self.cockpit.update(cx, |cockpit, _| cockpit.pick_review_base(thread.machine(), &workspace, &base));
        land(
            review,
            picked,
            cx,
            |_| true,
            |review, (), cx| review.pick_scope(Scope::Branch, cx),
            ReviewView::fail,
        );
    }

    /// Close the review beside `index` (escape in it, ⌘W while it holds
    /// focus): the keyboard is the Pane's at once, and its column slides
    /// shut until the board is as it was.
    pub(super) fn close_review(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(pane) = self.panes.get_mut(index) {
            pane.review.close();
            self.focus_pane(index, cx);
            cx.notify();
        }
    }

    /// The Pane whose review the Review's column shows: the focused one,
    /// while its review is open. None on the empty board and while a
    /// destination stands in the board's place.
    pub(super) fn review_pane(&self, cx: &gpui::App) -> Option<usize> {
        if self.empty_board_shown(cx) || self.destination_shown() {
            return None;
        }
        let index = self.board_pane(cx);
        self.panes
            .get(index)
            .is_some_and(|pane| pane.review.is_open())
            .then_some(index)
    }

    /// The Review's width at rest: its share of the content card, the
    /// hairline at its left its own (the prototype's flex 1.1 against the
    /// pane column's 1, its border in its box).
    pub(super) fn review_rest_w(&self) -> f32 {
        use ferrite_ui::theme::{HAIRLINE_W, READER_SHARE, WINDOW_PAD};
        let card = self.review_column.window_w - self.nav_slot_w() - WINDOW_PAD;
        let share = self.review_column.share.unwrap_or(READER_SHARE);
        HAIRLINE_W + (card - HAIRLINE_W).max(0.0) * share
    }

    /// How wide the Review's column ends up: at rest while the focused
    /// Pane's review is open, none otherwise.
    pub(super) fn review_target_w(&self, cx: &gpui::App) -> f32 {
        self.review_pane(cx).map_or(0.0, |_| self.review_rest_w())
    }

    /// The Review's column on screen this frame.
    pub(super) fn review_column_w(&self, cx: &gpui::App) -> f32 {
        if self.columns.measuring_rest() {
            return self.review_target_w(cx);
        }
        match self.columns.review_drawn() {
            Some(drawn) => self.review_rest_w() * drawn,
            None => 0.0,
        }
    }

    /// Each frame, before the columns are tended: the window's width the
    /// Review's share is of.
    pub(super) fn measure_review_column(&mut self, window: &Window) {
        self.review_column.window_w = f32::from(window.viewport_size().width);
    }

    /// A press on the Review's left edge: the drag sets its share.
    fn begin_review_resize(&mut self, cx: &gpui::App) {
        self.land_review(cx);
        self.review_column.resizing = true;
    }

    /// The pointer moved; with the edge held, the Review's left edge
    /// follows it, within `SHARE_LIMITS` of the card.
    pub(super) fn review_pointer_moved(&mut self, position: Point<Pixels>, dragging: bool, cx: &mut Context<Self>) {
        use ferrite_ui::theme::{HAIRLINE_W, WINDOW_PAD};
        if !self.review_column.resizing {
            return;
        }
        if !dragging {
            self.review_column.resizing = false;
            return;
        }
        let right = self.review_column.window_w - WINDOW_PAD;
        let card = right - self.nav_slot_w() - HAIRLINE_W;
        if card <= 0.0 {
            return;
        }
        let (least, most) = SHARE_LIMITS;
        let share = ((right - f32::from(position.x) - HAIRLINE_W) / card).clamp(least, most);
        self.review_column.share = Some(share);
        cx.notify();
    }

    /// The button let go anywhere: the edge is no longer held.
    pub(super) fn review_pointer_released(&mut self) {
        self.review_column.resizing = false;
    }

    /// The Review's column while a review shows (the prototype's
    /// `.reader`): `SUNKEN`, a `LINE` hairline at its left, as wide as its
    /// slide has it. Its face keeps its width at rest, pinned to the card's
    /// right edge and clipped as it slides: the review's head (its tabs,
    /// level with the view head) over its body. A press lands on the Pane
    /// that opened it; its left edge drags its width.
    pub(super) fn review_column(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use ferrite_ui::theme::*;
        let index = self.columns.review_owner().and_then(|owner| self.index_of(owner))?;
        let slot = &self.panes[index].review;
        let shown = slot.shown()?;
        let sliding_out = !slot.is_open();
        let head = shown.view.update(cx, |review, cx| review.head(cx));
        let face = div()
            .debug_selector(|| "review-slot".into())
            .track_focus(&slot.focus)
            .key_context(ferrite_ui::keymap::READER)
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .w(px(self.review_rest_w() - HAIRLINE_W))
            .flex()
            .flex_col()
            .overflow_hidden()
            .font_family(FONT_UI)
            .text_size(px(T_MD))
            .line_height(px(LH_LG))
            .child(head)
            .child(shown.view.clone())
            .on_action(cx.listener(move |view, _: &panel::preview::Close, _, cx| view.close_review(index, cx)))
            .on_action(cx.listener(move |view, _: &ferrite_review::Close, _, cx| view.close_review(index, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                    view.focus_pane(index, cx);
                    cx.notify();
                }),
            );
        let edge = div()
            .id("review-edge")
            .debug_selector(|| "review-edge".into())
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(px(S2))
            .occlude()
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    view.begin_review_resize(cx);
                    cx.notify();
                }),
            );
        let drawn = self.review_column_w(cx);
        Some(
            div()
                .debug_selector(|| "review-column".into())
                .relative()
                .flex_shrink_0()
                .w(px(drawn))
                .overflow_hidden()
                .bg(rgb(SUNKEN))
                .when(drawn > 0., |column| column.border_l(px(HAIRLINE_W)).border_color(LINE))
                .child(face)
                .child(edge)
                .when(sliding_out, |column| column.child(super::columns::veil()))
                .into_any_element(),
        )
    }
}

/// Hand a review's read to `show` once it lands — or say why it could
/// not be read — unless `current` says the review moved on meanwhile.
fn land<T: Send + 'static>(
    review: Entity<ReviewView>,
    answer: std::io::Result<std::sync::mpsc::Receiver<std::io::Result<T>>>,
    cx: &mut Context<CockpitView>,
    current: impl Fn(&ReviewView) -> bool + 'static,
    show: impl FnOnce(&mut ReviewView, T, &mut Context<ReviewView>) + 'static,
    fail: impl FnOnce(&mut ReviewView, String, &mut Context<ReviewView>) + 'static,
) {
    land_built(review, answer, cx, |read| read, current, show, fail);
}

/// The files read, ready to draw.
fn built(files: Vec<ferrite_reviewr::ferrite::FileSides>) -> Vec<DiffFile> {
    files.into_iter().map(|sides| DiffFile::of(sides, false)).collect()
}

/// `land`, what was read `build` off the UI thread into what is shown.
#[allow(clippy::too_many_arguments)]
fn land_built<T: Send + 'static, U: Send + 'static>(
    review: Entity<ReviewView>,
    answer: std::io::Result<std::sync::mpsc::Receiver<std::io::Result<T>>>,
    cx: &mut Context<CockpitView>,
    build: impl FnOnce(T) -> U + Send + 'static,
    current: impl Fn(&ReviewView) -> bool + 'static,
    show: impl FnOnce(&mut ReviewView, U, &mut Context<ReviewView>) + 'static,
    fail: impl FnOnce(&mut ReviewView, String, &mut Context<ReviewView>) + 'static,
) {
    let review = review.downgrade();
    cx.spawn(async move |_, cx| {
        let read = ferrite_ui::answer::answered(answer, cx).await;
        let read = cx.background_executor().spawn(async move { read.map(build) }).await;
        review
            .update(cx, |review, cx| {
                if !current(review) {
                    return;
                }
                match read {
                    Ok(read) => show(review, read, cx),
                    Err(error) => fail(review, error.to_string(), cx),
                }
            })
            .ok();
    })
    .detach();
}

//! Changes in the window: the root's side of
//! `ferrite_tools::changes::ChangesView`, every diff the window has read,
//! which the root draws wherever it shows (`changes_pane`). The view asks
//! the root where a diff is read now through a `Source` (`changes_origin`);
//! what it asks of the window (a read, a stage, a file opened, a menu) it
//! says as a `ChangesEvent`. Git and the forge are the window's, so the root
//! asks them and hands the answers to the view.

use ferrite_tools::changes::{ChangesEvent, ChangesInputs, ChangesView, Diff, Origin, Reading};
use ferrite_ui::source::Source;
use gpui::{App, AppContext as _, Context, Div, Entity};

use crate::cockpit::context_menu::MenuTarget;
use crate::cockpit::menu_button::{Door, Edge};
use crate::cockpit::surfaces::SurfaceId;
use crate::cockpit::CockpitView;
use ferrite_core::ThreadKey;

impl CockpitView {
    /// The window's diffs, heard from their making. The view asks where a
    /// diff is read now as each answer lands (`changes_origin`).
    pub(in crate::cockpit) fn new_changes(cx: &mut Context<Self>) -> Entity<ChangesView> {
        let origin = Source::of(&cx.entity(), |root: &Self, diff: &Diff, cx| root.changes_origin(*diff, cx));
        let changes = cx.new(|_| ChangesView::new(origin));
        cx.subscribe(&changes, Self::on_changes_event).detach();
        changes
    }

    /// Where `diff` is read: its Thread's checkout on its Thread's machine,
    /// or the checkout or Project its pull request is read in.
    pub(in crate::cockpit) fn changes_origin(&self, diff: Diff, cx: &App) -> Option<Origin> {
        match diff {
            Diff::Changes(thread) => Some(Origin::new(
                self.thread_path(thread, cx)?,
                self.cockpit.read(cx).bridge(thread.machine()).cloned(),
            )),
            Diff::PullRequest(target) => Some(Origin::new(self.pr_source_path(target.source, cx)?, None)),
        }
    }

    /// `diff` as the Changes draw it in the Panel's Changes Surface. A
    /// pull request's Code is drawn by a view of its own
    /// (`ferrite_tools::changes::ChangesPane`), which its reader holds.
    pub(in crate::cockpit) fn changes_pane(&self, diff: Diff, cx: &mut Context<Self>) -> Div {
        let inputs = self.changes_inputs(diff, cx);
        self.tools.changes
            .update(cx, |changes, cx| changes.pane(diff, inputs, cx))
    }

    /// What `diff` draws of the window: its branch names, its scope's menu
    /// and the prompt its comments go to.
    pub(in crate::cockpit) fn changes_inputs(&self, diff: Diff, cx: &App) -> ChangesInputs {
        let thread = diff.local_thread();
        ChangesInputs {
            head: thread.and_then(|thread| self.thread_branch(thread)),
            default_branch: thread
                .and_then(|thread| self.facts.get(thread))
                .and_then(|facts| facts.default_branch.clone()),
            scope: self.doors().door(MenuTarget::ChangesScope(diff)),
            composer: thread
                .and_then(|thread| self.panes.get(self.pane_for(thread)?))
                .map(|pane| pane.read(cx).composer.clone()),
        }
    }

    /// `diff`, made and read the first time it is asked for. A pull
    /// request's is read once its snapshot says where its head is, and again
    /// each time that moves.
    pub(in crate::cockpit) fn ensure_diff(&mut self, diff: Diff, cx: &mut Context<Self>) {
        let head = match diff {
            Diff::Changes(_) => None,
            Diff::PullRequest(target) => match self.pull_request.read(cx).snapshot(target) {
                Some(pr) => pr.head_oid.clone(),
                None => return,
            },
        };
        if self.tools.changes.update(cx, |changes, cx| changes.make(diff, cx)) {
            self.read_diff(diff, false, cx);
        }
        if let Some(head) = head {
            self.tools.changes.update(cx, |changes, cx| changes.at(diff, &head, cx));
        }
    }

    /// Ask where `thread`'s checkout stands; its Changes are read again if
    /// it moved since they were.
    pub(in crate::cockpit) fn look_at_changes(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let diff = Diff::Changes(thread);
        if !self.tools.changes.read(cx).wants_look(diff) {
            return;
        }
        let Some(origin) = self.changes_origin(diff, cx) else {
            return;
        };
        let answer = self
            .cockpit
            .update(cx, |cockpit, _| cockpit.changes_revision(diff.machine(), origin.root()));
        self.tools.changes.update(cx, |changes, cx| changes.wait_look(diff, origin, answer, cx));
    }

    /// Ask for `diff` in its scope, and hand the answer to the Changes.
    pub(in crate::cockpit) fn read_diff(&mut self, diff: Diff, keep_shown: bool, cx: &mut Context<Self>) {
        let Some(origin) = self.changes_origin(diff, cx) else {
            return;
        };
        let Some((generation, reading)) = self
            .tools.changes
            .update(cx, |changes, cx| changes.begin_read(diff, keep_shown, cx))
        else {
            return;
        };
        match (diff, reading) {
            (Diff::Changes(_), Reading::Review(read)) => {
                let answer = self
                    .cockpit
                    .update(cx, |cockpit, _| cockpit.review_diff(diff.machine(), origin.root(), read));
                self.tools.changes.update(cx, |changes, cx| changes.wait_files(diff, generation, origin, answer, cx));
            }
            (Diff::Changes(_), Reading::Changes(scope)) => {
                let answer = self
                    .cockpit
                    .update(cx, |cockpit, _| cockpit.changes(diff.machine(), origin.root(), scope));
                self.tools.changes.update(cx, |changes, cx| {
                    changes.wait_local(diff, generation, origin, answer, cx)
                });
            }
            (Diff::PullRequest(target), _) => {
                let answer = if !crate::cockpit::reads_forge(self.cockpit.read(cx), origin.root()) {
                    Err(std::io::Error::other(
                        "No published diff fixture for this pull request",
                    ))
                } else {
                    let url = self.pr_url(target, cx);
                    self.cockpit.update(cx, |cockpit, _| {
                        cockpit.review_pull_request_diff(diff.machine(), origin.root(), target.number, url.as_deref())
                    })
                };
                self.tools.changes.update(cx, |changes, cx| {
                    changes.wait_files(diff, generation, origin, answer, cx)
                });
            }
        }
    }

    /// Stage or unstage `path` in `diff`'s checkout; the Changes read the
    /// list again once git answers.
    fn stage_file(&mut self, diff: Diff, path: String, stage: bool, cx: &mut Context<Self>) {
        let Some(origin) = diff.local_thread().and_then(|_| self.changes_origin(diff, cx)) else {
            return;
        };
        let Some(generation) = self.tools.changes.update(cx, |changes, _| changes.begin_stage(diff)) else {
            return;
        };
        let outcome = self.cockpit.update(cx, |cockpit, _| {
            cockpit.set_file_staged(diff.machine(), origin.root(), path.clone(), stage)
        });
        self.tools.changes.update(cx, |changes, cx| {
            changes.wait_stage(diff, generation, origin, path, stage, outcome, cx)
        });
    }

    /// A Files tab's `Show changes`: the Changes column opens on that file,
    /// its diff unfolded and in view.
    pub(in crate::cockpit) fn show_changes_of(
        &mut self,
        thread: ThreadKey,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        self.upsert_surface(thread, SurfaceId::Changes, cx);
        self.tools.changes
            .update(cx, |changes, cx| changes.reveal(Diff::Changes(thread), path, cx));
    }

    pub(in crate::cockpit) fn on_changes_event(
        &mut self,
        _: Entity<ChangesView>,
        event: &ChangesEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            ChangesEvent::Read { diff, keep_shown } => self.read_diff(*diff, *keep_shown, cx),
            ChangesEvent::Stage { diff, path, stage } => {
                self.stage_file(*diff, path.clone(), *stage, cx)
            }
            ChangesEvent::Open { thread, path } => {
                if let Some(root) = self.thread_path(*thread, cx) {
                    self.open_in_files(*thread, root.join(path), None, false, cx);
                }
            }
            ChangesEvent::Scope { diff } => {
                if let Some(origin) = self.changes_origin(*diff, cx) {
                    let commits = self
                        .cockpit
                        .update(cx, |cockpit, _| cockpit.review_commits(diff.machine(), origin.root()));
                    self.tools.changes.update(cx, |changes, cx| changes.wait_commits(*diff, commits, cx));
                }
                self.toggle_door(Door::new(MenuTarget::ChangesScope(*diff), Edge::Left), cx)
            }
            ChangesEvent::Commits { diff } => self.refresh_context_menu(MenuTarget::ChangesScope(*diff), cx),
            ChangesEvent::Base { diff, at } => {
                self.open_context_menu(MenuTarget::ChangesBase(*diff), *at, cx)
            }
        }
    }
}

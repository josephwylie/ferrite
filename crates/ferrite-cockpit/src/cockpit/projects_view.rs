//! Settings › Projects in the window (ADR 0041). The page is
//! `ferrite_settings::projects::ProjectsView`, which the Settings sheet
//! holds. It reads every Project through a `Source` the root makes over
//! itself (`projects_inputs`); a confirmed removal it says as a
//! `ProjectsEvent`, which the root carries out here. Each Thread that
//! records the Project is deleted as the nav's Delete deletes one, and
//! once all have answered the Project goes. Its Server refuses a Project
//! any Thread still records, so a refused delete leaves the Project, and
//! the next press deletes what is left. How a removal went goes back to
//! the page (`answered`), which says in a plain line under the Project's
//! row that one stopped short; the Servers' own words go to the
//! diagnostics log. Whether a Project can go now, and whether its last
//! removal is still being answered, are the page's.

use std::num::NonZeroUsize;

use super::*;
use ferrite_settings::projects::{ListedProject, ProjectsEvent, ProjectsView, Refusal};
use gpui::App;

impl CockpitView {
    /// Every Project of every machine, with how many Threads record it and
    /// how many of those work now.
    pub(super) fn projects_inputs(&self, cx: &App) -> Vec<ListedProject> {
        let cockpit = self.cockpit.read(cx);
        let by_project = cockpit.threads_by_project();
        self.every_project(cx)
            .into_iter()
            .map(|(key, project, title)| {
                let threads = by_project.get(&key).map_or(&[][..], Vec::as_slice);
                ListedProject {
                    key,
                    title: title.into(),
                    root: project.root.clone(),
                    threads: threads.len(),
                    working: threads
                        .iter()
                        .filter(|thread| cockpit.thread(**thread).is_some_and(|open| open.at_work()))
                        .count(),
                }
            })
            .collect()
    }

    /// Delete every Thread, open or parked, owned ones too, that records
    /// the Project, then the Project, and answer `page`. The page says it
    /// only while none of them works and no removal of it is being
    /// answered.
    pub(super) fn on_projects_event(
        &mut self,
        page: Entity<ProjectsView>,
        event: &ProjectsEvent,
        cx: &mut Context<Self>,
    ) {
        let ProjectsEvent::Remove(project) = *event;
        let page = page.downgrade();
        let threads = self
            .cockpit
            .read(cx)
            .threads_by_project()
            .remove(&project)
            .unwrap_or_default();
        let answer = move |refusal: Option<Refusal>, cx: &mut App| {
            let _ = page.update(cx, |page, cx| page.answered(project, refusal, cx));
        };
        self.delete_threads(
            threads,
            move |view, deleted, cx| {
                view.sync_panes(cx);
                view.parked_changed(cx);
                let refused: Vec<_> = deleted
                    .into_iter()
                    .filter_map(|(thread, deleted)| Some((thread, deleted.err()?)))
                    .collect();
                // The page says how many; why is the diagnostics log's.
                for (thread, error) in &refused {
                    let thread = thread.thread();
                    ferrite_core::log!("removing a project: thread {thread} was not deleted: {error}");
                }
                if let Some(count) = NonZeroUsize::new(refused.len()) {
                    answer(Some(Refusal::Threads(count)), cx);
                    cx.notify();
                    return;
                }
                let removed = view
                    .cockpit
                    .update(cx, |cockpit, _| cockpit.remove_project(project));
                view.when_answered(
                    removed,
                    move |view, removed, cx| {
                        if removed.is_ok() && view.nav_filter == Some(project) {
                            view.nav_filter = None;
                        }
                        let refusal = removed.err().map(|error| {
                            ferrite_core::log!("a project was not removed: {error}");
                            Refusal::Project
                        });
                        answer(refusal, cx);
                        cx.notify();
                    },
                    cx,
                );
            },
            cx,
        );
    }
}

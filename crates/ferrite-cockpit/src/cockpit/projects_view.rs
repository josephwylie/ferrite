//! Settings › Projects in the window (ADR 0041). The page is
//! `ferrite_settings::projects::ProjectsView`, which the Settings sheet
//! holds. It reads every Project through a `Source` the root makes over
//! itself (`projects_inputs`); a confirmed removal it says as a
//! `ProjectsEvent`, which the root carries out here. Each Thread that
//! records the Project is deleted as the nav's Delete deletes one, and
//! once all have answered the Project goes. Its Server refuses a Project
//! any Thread still records, so a refused delete leaves the Project, and
//! the next press deletes what is left. How a removal went goes back to
//! the page (`answered`), which says why one stopped short under the
//! Project's row. Whether a Project can go now, and whether its last
//! removal is still being answered, are the page's.

use super::*;
use ferrite_settings::projects::{ListedProject, ProjectsEvent, ProjectsView, Refusal};
use gpui::App;
use std::collections::HashMap;

impl CockpitView {
    /// Every Project of every machine, with how many Threads record it and
    /// how many of those work now.
    pub(super) fn projects_inputs(&self, cx: &App) -> Vec<ListedProject> {
        let cockpit = self.cockpit.read(cx);
        let mut counts: HashMap<ProjectKey, (usize, usize)> = HashMap::new();
        for thread in cockpit.known_threads() {
            if let Some(project) = cockpit.project_of(thread) {
                let (threads, working) = counts.entry(project).or_default();
                *threads += 1;
                *working += usize::from(cockpit.thread(thread).is_some_and(|open| open.at_work()));
            }
        }
        self.every_project(cx)
            .into_iter()
            .map(|(key, project, title)| {
                let (threads, working) = counts.get(&key).copied().unwrap_or_default();
                ListedProject {
                    key,
                    title: title.into(),
                    root: project.root.clone(),
                    threads,
                    working,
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
        let threads: Vec<ThreadKey> = {
            let cockpit = self.cockpit.read(cx);
            cockpit
                .known_threads()
                .into_iter()
                .filter(|thread| cockpit.project_of(*thread) == Some(project))
                .collect()
        };
        let answer = move |refusal: Option<Refusal>, cx: &mut App| {
            let _ = page.update(cx, |page, cx| page.answered(project, refusal, cx));
        };
        self.delete_threads(
            threads,
            move |view, deleted, cx| {
                view.sync_panes(cx);
                view.parked_changed(cx);
                let refused: Vec<String> = deleted
                    .into_iter()
                    .filter_map(|(_, deleted)| deleted.err())
                    .map(|error| error.to_string())
                    .collect();
                if let Some(last) = refused.last() {
                    let count = refused.len();
                    answer(Some(Refusal::Threads { count, last: last.clone() }), cx);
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
                        answer(removed.err().map(|error| Refusal::Project(error.to_string())), cx);
                        cx.notify();
                    },
                    cx,
                );
            },
            cx,
        );
    }
}

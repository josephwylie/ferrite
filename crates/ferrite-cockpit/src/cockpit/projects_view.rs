//! Settings › Projects in the window (ADR 0041). The page is
//! `ferrite_settings::projects::ProjectsView`, which the Settings sheet
//! holds. It reads every Project through a `Source` the root makes over
//! itself (`projects_inputs`); a confirmed removal it says as a
//! `ProjectsEvent`, which the root carries out here. Each Thread that
//! records the Project is deleted as the nav's Delete deletes one, and
//! once all have answered the Project goes. Its Server refuses a Project
//! any Thread still records, so a refused delete leaves the Project, and
//! the next press deletes what is left. Why a removal stopped short goes
//! back to the page, which says it under the Project's row.

use super::*;
use ferrite_settings::projects::{ListedProject, ProjectsEvent, ProjectsView};
use gpui::{App, WeakEntity};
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
                *working += usize::from(self.at_work(thread, cx));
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

    /// Whether `thread` is open and works (ADR 0015).
    fn at_work(&self, thread: ThreadKey, cx: &App) -> bool {
        self.cockpit
            .read(cx)
            .thread(thread)
            .is_some_and(|open| open.at_work())
    }

    pub(super) fn on_projects_event(
        &mut self,
        page: Entity<ProjectsView>,
        event: &ProjectsEvent,
        cx: &mut Context<Self>,
    ) {
        let ProjectsEvent::Remove(project) = *event;
        self.remove_project_with_threads(project, page.downgrade(), cx);
    }

    /// Delete every Thread, open or parked, owned ones too, that records
    /// `project`, then `project`, and tell `page` why if it stops short.
    /// A press while one is at work, or while the last press is still
    /// being answered, does nothing.
    fn remove_project_with_threads(
        &mut self,
        project: ProjectKey,
        page: WeakEntity<ProjectsView>,
        cx: &mut Context<Self>,
    ) {
        let threads: Vec<ThreadKey> = {
            let cockpit = self.cockpit.read(cx);
            cockpit
                .known_threads()
                .into_iter()
                .filter(|thread| cockpit.project_of(*thread) == Some(project))
                .collect()
        };
        if threads.iter().any(|thread| self.at_work(*thread, cx))
            || !self.removing_projects.insert(project)
        {
            return;
        }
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
                if let Some(reason) = refused.last() {
                    view.removing_projects.remove(&project);
                    let reason = match refused.len() {
                        1 => format!("1 thread not deleted: {reason}"),
                        count => format!("{count} threads not deleted, last: {reason}"),
                    };
                    let _ = page.update(cx, |page, cx| page.refused(project, reason.into(), cx));
                    cx.notify();
                    return;
                }
                let removed = view
                    .cockpit
                    .update(cx, |cockpit, _| cockpit.remove_project(project));
                view.when_answered(
                    removed,
                    move |view, removed, cx| {
                        view.removing_projects.remove(&project);
                        match removed {
                            Ok(()) => {
                                if view.nav_filter == Some(project) {
                                    view.nav_filter = None;
                                }
                            }
                            Err(error) => {
                                let reason = format!("Project not removed: {error}");
                                let _ = page.update(cx, |page, cx| page.refused(project, reason.into(), cx));
                            }
                        }
                        cx.notify();
                    },
                    cx,
                );
            },
            cx,
        );
    }
}

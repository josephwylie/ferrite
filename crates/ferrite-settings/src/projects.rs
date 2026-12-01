//! Projects (ADR 0041): the Settings page that lists every Project on
//! every Machine and removes one with its Threads. It lives with the
//! Settings sheet and owns only which row asks for its confirm and why the
//! last removal stopped short, so both go with the sheet. What it lists it
//! reads through a `Source` (`ListedProject`, one per Project); a
//! confirmed removal it says as a `ProjectsEvent`, which the window
//! carries out: deleting each Thread that records the Project, then the
//! Project. A refusal it hears back as `refused`.

use std::path::PathBuf;
use std::rc::Rc;

use ferrite_core::ProjectKey;
use ferrite_ui::components::home_relative;
use ferrite_ui::frame::settings::{self, ProjectAction, ProjectRow};
use ferrite_ui::source::Source;
use gpui::{App, Context, EventEmitter, SharedString, Window};

/// One Project, as the page lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedProject {
    pub key: ProjectKey,
    /// Its title, after its machine's name when that is not this computer.
    pub title: SharedString,
    /// Its main directory.
    pub root: PathBuf,
    /// How many Threads, open or parked, record it.
    pub threads: usize,
    /// How many of those work now (ADR 0015).
    pub working: usize,
}

/// What the page asks of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectsEvent {
    /// Delete every Thread that records this Project, then the Project.
    Remove(ProjectKey),
}

pub struct ProjectsView {
    /// Every Project, as the window has them.
    inputs: Source<Vec<ListedProject>, ()>,
    /// The Project whose Remove waits for its confirm.
    asking: Option<ProjectKey>,
    /// The Project whose last removal stopped short, and why: said under
    /// its row until that row's Remove is pressed again.
    refused: Option<(ProjectKey, SharedString)>,
}

impl EventEmitter<ProjectsEvent> for ProjectsView {}

fn action(
    cx: &Context<ProjectsView>,
    act: impl Fn(&mut ProjectsView, &mut Context<ProjectsView>) + 'static,
) -> settings::WindowAct {
    let view = cx.entity().downgrade();
    Rc::new(move |_: &mut Window, cx: &mut App| {
        let _ = view.update(cx, |view, cx| act(view, cx));
    })
}

impl ProjectsView {
    pub fn new(inputs: Source<Vec<ListedProject>, ()>) -> Self {
        Self {
            inputs,
            asking: None,
            refused: None,
        }
    }

    /// The window's answer to a removal that stopped short: why.
    pub fn refused(&mut self, project: ProjectKey, reason: SharedString, cx: &mut Context<Self>) {
        self.refused = Some((project, reason));
        cx.notify();
    }

    /// The page's one group, for the Settings sheet.
    pub fn groups(&mut self, cx: &mut Context<Self>) -> Vec<settings::Group> {
        let projects = self.inputs.read(&(), cx).unwrap_or_default();
        // An ask ends with its Project, or once a Thread of it works.
        if !projects
            .iter()
            .any(|project| Some(project.key) == self.asking && project.working == 0)
        {
            self.asking = None;
        }
        let rows = projects
            .into_iter()
            .enumerate()
            .map(|(index, project)| self.row(index, project, cx));
        let group = settings::Group::new(None).rows(rows);
        if group.rows.is_empty() {
            return vec![group.note("No projects")];
        }
        vec![group]
    }

    fn row(&self, index: usize, project: ListedProject, cx: &Context<Self>) -> settings::Row {
        let ListedProject {
            key,
            title,
            root,
            threads,
            working,
        } = project;
        let action = if self.asking == Some(key) {
            ProjectAction::Confirm {
                label: if threads == 0 {
                    "Remove".into()
                } else {
                    format!("Delete {}", thread_count(threads)).into()
                },
                cancel: action(cx, |view, cx| {
                    view.asking = None;
                    cx.notify();
                }),
                confirm: action(cx, move |view, cx| {
                    view.asking = None;
                    cx.emit(ProjectsEvent::Remove(key));
                    cx.notify();
                }),
            }
        } else {
            ProjectAction::Remove {
                enabled: working == 0,
                ask: action(cx, move |view, cx| {
                    view.asking = Some(key);
                    if view.refused.as_ref().is_some_and(|(project, _)| *project == key) {
                        view.refused = None;
                    }
                    cx.notify();
                }),
            }
        };
        let path: SharedString = home_relative(&root).into();
        let count = if working > 0 {
            format!("{working} running")
        } else {
            thread_count(threads)
        };
        settings::Row::new(
            title,
            "",
            vec![path.clone()],
            settings::Control::Project(ProjectRow {
                index,
                path,
                count: count.into(),
                running: working > 0,
                action,
                refusal: self
                    .refused
                    .as_ref()
                    .filter(|(project, _)| *project == key)
                    .map(|(_, reason)| reason.clone()),
            }),
        )
    }
}

/// `61 threads`, `1 thread`, `No threads`.
fn thread_count(threads: usize) -> String {
    match threads {
        0 => "No threads".into(),
        1 => "1 thread".into(),
        n => format!("{n} threads"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::project::ProjectId;
    use ferrite_ui::testing::{click, mount, record, shows, Heard};
    use gpui::component::input::InputState;
    use gpui::prelude::*;
    use gpui::{div, px, Entity, FocusHandle, TestAppContext, VisualTestContext};

    /// The Settings sheet's part in it: the Projects page, drawn as the app
    /// draws the sheet (`ferrite_frame`).
    struct Host {
        page: Entity<ProjectsView>,
        search: Entity<InputState>,
        focus: FocusHandle,
    }

    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let groups = self.page.update(cx, |page, cx| page.groups(cx));
            let sheet = ferrite_ui::frame::SettingsSheet {
                pages: vec![settings::page(settings::PageKey::Projects, groups)],
                selected: settings::PageKey::Projects,
                search: self.search.clone(),
                focus: self.focus.clone(),
                select: Rc::new(|_, _, _| {}),
                step: Box::new(|_, _, _| {}),
                close: Box::new(|_, _| {}),
            };
            let drawn = ferrite_ui::frame::active().settings(sheet, window, cx);
            div()
                .size_full()
                .relative()
                .child(ferrite_ui::sheet::veil().child(drawn.card))
        }
    }

    /// The Projects as the window keeps them.
    struct Kept(Vec<ListedProject>);

    fn listed(id: u64, title: &str, threads: usize, working: usize) -> ListedProject {
        ListedProject {
            key: ProjectKey::fixture(1, ProjectId(id)),
            title: title.to_string().into(),
            root: PathBuf::from(format!("/work/{title}")),
            threads,
            working,
        }
    }

    /// `ferrite` with 61 Threads, `chess` with one at work, `empty`
    /// with none and `solo` with one.
    fn four() -> Vec<ListedProject> {
        vec![
            listed(1, "ferrite", 61, 0),
            listed(2, "chess", 1, 1),
            listed(3, "empty", 0, 0),
            listed(4, "solo", 1, 0),
        ]
    }

    /// The page in a window of its own, reading `projects` as the window
    /// keeps them.
    fn open(
        projects: Vec<ListedProject>,
        cx: &mut TestAppContext,
    ) -> (Entity<Host>, Entity<Kept>, &mut VisualTestContext) {
        ferrite_ui::frame::install(ferrite_frame::Frame { menus: Vec::new });
        let kept = cx.new(|_| Kept(projects));
        let source = Source::of(&kept, |kept: &Kept, _: &(), _| Some(kept.0.clone()));
        let (host, cx) = mount(cx, move |window, cx| Host {
            page: cx.new(|_| ProjectsView::new(source)),
            search: cx.new(|cx| InputState::new(window, cx).placeholder("Search")),
            focus: cx.focus_handle(),
        });
        cx.simulate_resize(gpui::size(px(1000.), px(700.)));
        cx.run_until_parked();
        (host, kept, cx)
    }

    fn heard(host: &Entity<Host>, cx: &mut VisualTestContext) -> Heard<ProjectsEvent> {
        let page = host.read_with(cx, |host, _| host.page.clone());
        record(cx, &page, |event: &ProjectsEvent| *event)
    }

    /// The words drawn as `selector`.
    fn text(cx: &mut VisualTestContext, selector: &str) -> String {
        cx.update(|window, _| window.debug_text(selector))
            .unwrap_or_default()
            .join(" ")
    }

    fn keep(kept: &Entity<Kept>, cx: &mut VisualTestContext, change: impl FnOnce(&mut Vec<ListedProject>)) {
        kept.update(cx, |kept, cx| {
            change(&mut kept.0);
            cx.notify();
        });
        cx.run_until_parked();
    }

    /// Each row says how many Threads it would take; Remove asks on its
    /// own row, one row at a time, and only the confirm says it to the
    /// window.
    #[gpui::test]
    fn remove_asks_on_its_row_and_the_confirm_tells_the_window(cx: &mut TestAppContext) {
        let (host, _kept, cx) = open(four(), cx);
        let heard = heard(&host, cx);
        assert_eq!(text(cx, "project-count-0"), "61 threads");
        assert_eq!(text(cx, "project-count-1"), "1 running");
        assert_eq!(text(cx, "project-count-2"), "No threads");
        assert_eq!(text(cx, "project-count-3"), "1 thread");

        click(cx, "project-remove-0");
        assert!(!shows(cx, "project-remove-0"));
        assert_eq!(text(cx, "project-cancel-0"), "Cancel");
        assert_eq!(text(cx, "project-confirm-0"), "Delete 61 threads");
        assert!(heard.take().is_empty(), "Remove alone removes nothing");

        click(cx, "project-remove-3");
        assert!(shows(cx, "project-remove-0"), "one row asks at a time");
        assert!(!shows(cx, "project-confirm-0"));
        assert_eq!(text(cx, "project-confirm-3"), "Delete 1 thread");

        click(cx, "project-cancel-3");
        assert!(shows(cx, "project-remove-3"));
        assert!(!shows(cx, "project-confirm-3"));
        assert!(heard.take().is_empty(), "Cancel removes nothing");

        click(cx, "project-remove-2");
        assert_eq!(text(cx, "project-confirm-2"), "Remove");
        click(cx, "project-confirm-2");
        assert_eq!(heard.take(), [ProjectsEvent::Remove(listed(3, "empty", 0, 0).key)]);
        assert!(shows(cx, "project-remove-2"));
    }

    /// A Project with a Thread at work takes no press, and an ask ends
    /// once one of its Threads starts working.
    #[gpui::test]
    fn a_project_with_a_working_thread_takes_no_press(cx: &mut TestAppContext) {
        let (host, kept, cx) = open(four(), cx);
        let heard = heard(&host, cx);
        click(cx, "project-remove-1");
        assert!(!shows(cx, "project-confirm-1"));
        assert!(heard.take().is_empty());

        click(cx, "project-remove-0");
        keep(&kept, cx, |projects| projects[0].working = 2);
        assert_eq!(text(cx, "project-count-0"), "2 running");
        assert!(!shows(cx, "project-confirm-0"));
        keep(&kept, cx, |projects| projects[0].working = 0);
        assert!(!shows(cx, "project-confirm-0"), "the ask does not come back");
        assert!(heard.take().is_empty());
    }

    /// A removal that stopped short says why under its own row, until that
    /// row's Remove is pressed again.
    #[gpui::test]
    fn a_refusal_is_said_under_its_row_until_it_is_pressed_again(cx: &mut TestAppContext) {
        let (host, _kept, cx) = open(four(), cx);
        let page = host.read_with(cx, |host, _| host.page.clone());
        let solo = listed(4, "solo", 1, 0).key;
        page.update(cx, |page, cx| page.refused(solo, "1 thread not deleted: unreadable".into(), cx));
        cx.run_until_parked();
        assert_eq!(text(cx, "project-refusal-3"), "1 thread not deleted: unreadable");
        assert!(!shows(cx, "project-refusal-0"));

        click(cx, "project-remove-0");
        assert!(shows(cx, "project-refusal-3"), "another row's press leaves it");
        click(cx, "project-remove-3");
        assert!(!shows(cx, "project-refusal-3"));
    }

    /// Search finds the page by its name, with Projects or without.
    #[gpui::test]
    fn search_finds_the_page_by_its_name(cx: &mut TestAppContext) {
        let (host, kept, cx) = open(four(), cx);
        let search = host.read_with(cx, |host, _| host.search.clone());
        search.update_in(cx, |search, window, cx| search.set_value("Projects", window, cx));
        cx.run_until_parked();
        assert!(shows(cx, "project-remove-3"));
        keep(&kept, cx, Vec::clear);
        assert!(text(cx, "settings-card").contains("No projects"));
    }
}

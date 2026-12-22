//! The view head (the prototype's `.head`): the pane column's first row,
//! `HEAD` high. Its crumbs name what the board shows: a Thread's Project
//! and title, a side chat's parent between them, and while the Pane shows
//! a subagent, the agent's name after the Thread's title; the Factory's
//! and the pull requests' trails alike. The title is the door to the
//! Thread's menu (a press hangs it under the title, a double-click renames
//! the Thread in place). The head's tools stand at its end (ADR 0039): the
//! details card's toggle and the Panel's; over a destination, its own
//! (`destination_tools`). While the sidebar is folded the
//! head also holds the traffic lights' room and the history arrows, which
//! otherwise stand in the sidebar's head.
//!
//! The titlebar's drag strip lies under the row: only its controls take
//! the pointer, so a press anywhere else in it drags the window.

use super::*;
use ferrite_core::activity::Subject;
use ferrite_factory::board::Surface;
use super::menu_button::{Door, Edge};
use ferrite_ui::components::{bound_chord, icon_button_as, IconSize, IconState, Tip};
use ferrite_ui::{icons, theme};

impl CockpitView {
    /// The head over the board: the crumbs of what the board shows, and,
    /// for a Thread, its tools.
    pub(super) fn view_head(&self, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(test)]
        ferrite_ui::testing::built("head");
        let crumbs = if self.factory().is_some() {
            self.factory_crumbs(cx)
        } else if self.prs_shown() {
            self.prs_crumbs(cx)
        } else if self.usage_shown() {
            vec![current_crumb("Usage".into()).debug_selector(|| "view-head-usage".into()).into_any_element()]
        } else if self.empty_board_shown(cx) {
            Vec::new()
        } else {
            self.thread_crumbs(cx)
        };
        let menu_thread = self
            .focused_thread(cx)
            .filter(|_| !self.empty_board_shown(cx) && !self.destination_shown());
        let folded = self.columns.nav_folded();
        div()
            .debug_selector(|| "view-head".into())
            .when_some(menu_thread, |head, thread| {
                head.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        view.open_context_menu(MenuTarget::Thread(thread), event.position, cx);
                    }),
                )
            })
            .flex_shrink_0()
            .h(px(theme::HEAD))
            .flex()
            .items_center()
            .gap(px(theme::S2))
            .pl(px(if folded { theme::S4 } else { theme::S6 }))
            .pr(px(theme::S4 + self.caption_room(cx)))
            .font_family(theme::FONT_UI)
            .text_size(px(theme::T_MD))
            .font_weight(theme::W_BODY)
            .line_height(px(theme::LH_LG))
            .whitespace_nowrap()
            .when(folded, |head| {
                head.child(div().flex_shrink_0().w(px(theme::TRAFFIC_W)))
                    .child(self.history_arrows(cx).mx(px(theme::S2)))
            })
            .when(!crumbs.is_empty(), |head| head.child(breadcrumb(crumbs)))
            .children(self.head_tools(cx))
            .into_any_element()
    }

    /// What the head leaves at its end for the caption buttons: on
    /// Windows with no Panel beside it, they stand over the card's corner.
    fn caption_room(&self, cx: &gpui::App) -> f32 {
        if self.panel_drawn_pane(cx).is_none() && ferrite_ui::frame::CUSTOM {
            super::panel::tools_inset() - theme::WINDOW_PAD
        } else {
            0.
        }
    }

    /// Back and forward (`history`), each disabled at its end, its tooltip
    /// naming the chord: in the sidebar's head, or the view head's while
    /// the sidebar is folded.
    pub(super) fn history_arrows(&self, cx: &mut Context<Self>) -> Div {
        let back = history_arrow(
            "history-back",
            icons::BACK,
            "Back",
            "cockpit::GoBack",
            self.history.can_go_back(),
            cx.listener(|view, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                view.step_history(-1, window, cx);
            }),
            cx,
        );
        let forward = history_arrow(
            "history-forward",
            icons::FORWARD,
            "Forward",
            "cockpit::GoForward",
            self.history.can_go_forward(),
            cx.listener(|view, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                view.step_history(1, window, cx);
            }),
            cx,
        );
        div()
            .debug_selector(|| "history-arrows".into())
            .flex()
            .flex_shrink_0()
            .occlude()
            .child(back)
            .child(forward)
    }

    /// Whether the head shows its tools: for a Thread, not a draft or the
    /// empty board.
    fn panel_toggle_shown(&self, cx: &gpui::App) -> bool {
        !self.empty_board_shown(cx) && !self.destination_shown() && self.focused_thread(cx).is_some()
    }

    /// The Factory's crumbs: its Project, `Factory`, `Archive` while the
    /// Archive shows, then the Task whose panel is on screen.
    fn factory_crumbs(&self, cx: &gpui::App) -> Vec<AnyElement> {
        let (Some(project), Some(view)) = (self.factory_project(), self.factory()) else {
            return Vec::new();
        };
        let view = view.read(cx);
        let on_board = view.surface() == Surface::Board;
        let archive = on_board && view.archive_shown();
        let task = self.open_task_now(cx).filter(|_| on_board);
        let factory = if task.is_some() || archive {
            quiet_crumb("Factory".into())
        } else {
            current_crumb("Factory".into())
        };
        let mut crumbs = vec![
            quiet_crumb(self.project_title(project, cx)).into_any_element(),
            factory.debug_selector(|| "view-head-factory".into()).into_any_element(),
        ];
        if archive {
            let word: SharedString = "Archive".into();
            let word = if task.is_some() { quiet_crumb(word) } else { current_crumb(word) };
            crumbs.push(word.debug_selector(|| "view-head-archive".into()).into_any_element());
        }
        crumbs.extend(task.map(|task| {
            current_crumb(task.title.clone().into())
                .debug_selector(|| "view-head-task".into())
                .into_any_element()
        }));
        crumbs
    }

    /// The pull requests' crumbs: their Project, `Pull requests`, then the
    /// PR whose detail shows; there `Pull requests` is the way back to the
    /// list.
    fn prs_crumbs(&self, cx: &gpui::App) -> Vec<AnyElement> {
        let prs = self.prs.read(cx);
        let detail = prs.detail_shown();
        let list: SharedString = "Pull requests".into();
        let list = match detail {
            Some(_) => {
                let prs = self.prs.clone();
                crumb("view-head-prs", "view-head-prs", "Back to the list".into(), move |_, _, cx| {
                    cx.stop_propagation();
                    prs.update(cx, |prs, cx| prs.close_detail(cx));
                })
                .child(div().min_w_0().truncate().child(list))
                .into_any_element()
            }
            None => current_crumb(list)
                .debug_selector(|| "view-head-prs".into())
                .into_any_element(),
        };
        let mut crumbs: Vec<AnyElement> = prs
            .project()
            .map(|project| quiet_crumb(self.project_title(project, cx)).into_any_element())
            .into_iter()
            .collect();
        crumbs.push(list);
        crumbs.extend(detail.map(|number| current_crumb(format!("#{number}").into()).into_any_element()));
        crumbs
    }

    /// A Project's title, for a crumb.
    fn project_title(&self, project: ProjectKey, cx: &gpui::App) -> SharedString {
        self.cockpit
            .read(cx)
            .project(project)
            .map(|project| SharedString::from(project.title.clone()))
            .unwrap_or_else(|| "Project".into())
    }

    /// The head's tools at its right end (ADR 0039): the details card's
    /// toggle and the Panel's, each pressed while its column shows; over a
    /// destination, the destination's own.
    fn head_tools(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.destination_shown() {
            return self.destination_tools(cx).map(|tools| {
                tools
                    .debug_selector(|| "title-tools".into())
                    .flex_shrink_0()
                    .ml_auto()
                    .into_any_element()
            });
        }
        if !self.panel_toggle_shown(cx) {
            return None;
        }
        let panel = icon_button_as(
            "panel-toggle",
            icons::PANEL_RIGHT,
            IconSize::Standard,
            "Toggle panel",
            IconState::Toggle(self.panel_pane(cx).is_some()),
            cx,
        )
        .occlude()
        .tip_with_key("Toggle panel", bound_chord("cockpit::TogglePanel"))
        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            view.toggle_panel_now(cx);
        }));
        Some(
            div()
                .debug_selector(|| "title-tools".into())
                .flex()
                .flex_shrink_0()
                .ml_auto()
                .items_center()
                .gap(px(theme::S2))
                .child(self.details_toggle(cx))
                .child(panel)
                .into_any_element(),
        )
    }

    /// A Thread's crumbs: its Project (a click starts a new Thread in
    /// it), a side chat's parent Thread, then the Thread's title; or, while
    /// the Pane shows a subagent, the Thread's title as a crumb back to it
    /// and the agent's name.
    fn thread_crumbs(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(thread) = self.focused_thread(cx) else {
            return Vec::new();
        };
        let mut crumbs: Vec<AnyElement> = self.head_project(thread, cx).into_iter().collect();
        if let Some((parent, _)) = self.panel.side_chat.read(cx).tab_of(thread) {
            crumbs.push(self.head_parent(parent, cx));
        }
        match self.shown_agent(thread, cx) {
            Some(agent) => crumbs.extend([
                self.head_thread(thread, cx),
                current_crumb(agent)
                    .debug_selector(|| "view-head-agent".into())
                    .into_any_element(),
            ]),
            None => crumbs.push(self.view_title(thread, cx)),
        }
        crumbs
    }

    /// The name of the subagent `thread`'s Pane shows, while it shows one.
    fn shown_agent(&self, thread: ThreadKey, cx: &gpui::App) -> Option<SharedString> {
        let index = self.pane_for(thread)?;
        let subject = &self.panes[index].read(cx).selected;
        if *subject == Subject::Main {
            return None;
        }
        let open = self.cockpit.read(cx).thread(thread)?;
        let agent = open
            .activity()
            .children()
            .into_iter()
            .find(|agent| agent.subject() == *subject)?;
        Some(super::subagents::agent_name(agent.info()).into())
    }

    /// The breadcrumb's Project, a crumb: a click starts a new Thread
    /// there.
    fn head_project(&self, thread: ThreadKey, cx: &mut Context<Self>) -> Option<AnyElement> {
        let facts = self.facts.get(thread)?;
        let (project, name) = (facts.project?, facts.project_label.clone()?);
        Some(
            crumb(
                ("view-head-project", thread.thread().get() as usize),
                "view-head-project",
                format!("New thread in {name}").into(),
                cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    view.open_draft_in_project(project, cx);
                }),
            )
            .flex_shrink_0()
            .child(div().min_w_0().truncate().child(name))
            .into_any_element(),
        )
    }

    /// The Thread's title as a crumb while its Pane shows a subagent: a
    /// click takes the Pane back to the Thread's own chat.
    fn head_thread(&self, thread: ThreadKey, cx: &mut Context<Self>) -> AnyElement {
        let title = self.facts.name(thread).clone();
        crumb(
            ("view-head-thread", thread.thread().get() as usize),
            "view-head-thread",
            title.clone(),
            cx.listener(move |view, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                view.select_subject(thread, Subject::Main, window, cx);
            }),
        )
        .child(div().min_w_0().truncate().child(title))
        .into_any_element()
    }

    /// A side chat's parent Thread, a crumb: a click opens it; its tooltip
    /// keeps the whole title.
    fn head_parent(&self, parent: ThreadKey, cx: &mut Context<Self>) -> AnyElement {
        let title = self.facts.name(parent).clone();
        crumb(
            ("view-head-parent", parent.thread().get() as usize),
            "view-head-parent",
            title.clone(),
            cx.listener(move |view, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                view.focus_thread(parent, cx);
            }),
        )
        .aria_label(format!("Open parent thread: {title}"))
        .child(div().min_w_0().truncate().child(title))
        .into_any_element()
    }

    /// The Thread's title, the breadcrumb's current item at `W_LABEL` in
    /// `TEXT`, at least `VIEW_TITLE_MIN_W`: the door to the Thread's menu,
    /// which a press hangs under it; a double-click renames it in place.
    fn view_title(&self, thread: ThreadKey, cx: &mut Context<Self>) -> AnyElement {
        if let Some((RenameTarget::ViewTitle(editing), editor)) = self.rename.shown() {
            if editing == thread {
                return ferrite_ui::field::in_place(editor.clone(), theme::S2)
                    .occlude()
                    .font_weight(theme::W_LABEL)
                    .text_color(rgb(theme::TEXT))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _: &MouseDownEvent, _, cx| cx.stop_propagation()),
                    )
                    .into_any_element();
            }
        }
        let name = self.facts.name(thread).clone();
        let door = title_door(thread);
        let up = self.doors().is_up(door);
        let title = div()
            .id(("view-title", thread.thread().get() as usize))
            .debug_selector(|| "view-title".into())
            .relative()
            .occlude()
            .flex_shrink(1.)
            .min_w(px(theme::VIEW_TITLE_MIN_W))
            .truncate()
            .cursor_pointer()
            .font_weight(theme::W_LABEL)
            .text_color(rgb(theme::TEXT))
            .child(name.clone())
            .when(!up, |title| title.tooltip(ferrite_ui::menu::tooltip(name)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        view.close_popup(cx);
                        view.start_rename(RenameTarget::ViewTitle(thread), cx);
                    } else {
                        view.toggle_door(door, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    view.open_context_menu(MenuTarget::Thread(thread), event.position, cx);
                }),
            );
        ferrite_ui::components::on_bounds(title, self.record_trigger(Door::key(door.target)))
            .into_any_element()
    }
}

/// One history arrow: an icon button pressing `step` while there is
/// somewhere to go, disabled at its end. The tooltip shows either way, so
/// the chord is learnt at the ends too.
fn history_arrow(
    key: &'static str,
    glyph: &'static str,
    label: &'static str,
    action: &'static str,
    enabled: bool,
    step: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    cx: &gpui::App,
) -> AnyElement {
    icon_button_as(key, glyph, IconSize::Standard, label, IconState::live(enabled), cx)
        .tip_with_key(label, bound_chord(action))
        .on_click(step)
        .into_any_element()
}

/// The title as the door to the Thread's menu, which hangs under it from
/// its left edge.
fn title_door(key: ThreadKey) -> Door {
    Door::new(MenuTarget::Title(key), Edge::Left)
}

/// The breadcrumb: its crumbs `S2` apart with a `/` between each two,
/// giving way before the tools.
fn breadcrumb(crumbs: Vec<AnyElement>) -> AnyElement {
    let mut items = Vec::with_capacity(2 * crumbs.len());
    for crumb in crumbs {
        if !items.is_empty() {
            items.push(separator());
        }
        items.push(crumb);
    }
    div()
        .debug_selector(|| "view-breadcrumb".into())
        .flex()
        .flex_shrink(1.)
        .min_w_0()
        .items_center()
        .gap(px(theme::S2))
        .children(items)
        .into_any_element()
}

/// A crumb before the title (the prototype's `.crumb`): `TEXT_3`, at most
/// `CRUMB_MAX_W`, lifting to `TEXT` under the pointer; `tip` its tooltip,
/// `press` its click. It takes its box out of the drag strip beneath.
fn crumb(
    id: impl Into<gpui::ElementId>,
    selector: &'static str,
    tip: SharedString,
    press: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || selector.into())
        .relative()
        .occlude()
        .flex()
        .flex_shrink(1.)
        .min_w_0()
        .max_w(px(theme::CRUMB_MAX_W))
        .cursor_pointer()
        .text_color(rgb(theme::TEXT_3))
        .hover(|style| style.text_color(rgb(theme::TEXT)))
        .tooltip(ferrite_ui::menu::tooltip(tip))
        .on_click(press)
}

/// A crumb that names and does nothing (the prototype's `.t3`): `TEXT_3`.
fn quiet_crumb(text: SharedString) -> Div {
    div()
        .flex_shrink_0()
        .text_color(rgb(theme::TEXT_3))
        .child(text)
}

/// The current crumb (the prototype's `.title`): `W_LABEL` in `TEXT`, cut
/// before the tools, never narrower than `VIEW_TITLE_MIN_W`.
fn current_crumb(text: SharedString) -> Div {
    div()
        .flex_shrink(1.)
        .min_w(px(theme::VIEW_TITLE_MIN_W))
        .truncate()
        .font_weight(theme::W_LABEL)
        .text_color(rgb(theme::TEXT))
        .child(text)
}

/// The breadcrumb's `/`, in `TEXT_3`.
fn separator() -> AnyElement {
    div()
        .debug_selector(|| "view-head-separator".into())
        .flex_shrink_0()
        .text_color(rgb(theme::TEXT_3))
        .child("/")
        .into_any_element()
}

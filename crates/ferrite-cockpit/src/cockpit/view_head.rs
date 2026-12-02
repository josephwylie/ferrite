//! The view head (SPEC §5.2): the content card's head row over the board
//! (the prototype's `.head`).
//!
//! Solo names the focused Thread with a breadcrumb (`solo_head`): its
//! Project and a side chat's parent in `TEXT_3`, then its title. The title
//! is the door to the Thread's menu (a press hangs it under the title, a
//! double-click renames the Thread in place). While the Pane shows a
//! subagent the Thread's title steps back into the crumbs and the agent's
//! name is the title. The head's two tools stand at its right end (ADR
//! 0039): the details card's toggle and the Panel's. Everything else the
//! old tools opened is a Surface of the Panel, opened from its `+` menu or
//! its chord.
//!
//! The head is an overlay laid after the titlebar's drag strip (the
//! frame's titlebar), over the card the board already paints: it paints
//! nothing and adds no layout. Only its controls occlude, so a press
//! anywhere else in the row still lands on the strip beneath and drags the
//! window (on Windows, the controls take their region out of the strip's
//! `Drag` hit test the same way).

use super::*;
use ferrite_core::activity::Subject;
use ferrite_factory::board::Surface;
use super::menu_button::{Door, Edge};
use ferrite_ui::components::{bound_chord, icon_button_as, IconSize, IconState, Tip};
use ferrite_ui::{icons, theme};

impl CockpitView {
    /// The head over the board: the shown Thread's name, when the board
    /// shows one, and its tools.
    pub(super) fn view_head(&self, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(test)]
        drawn::built_head();
        let mut parts = Vec::new();
        if self.factory().is_some() {
            parts.extend(self.factory_head(cx));
        } else if self.prs_shown() {
            let prs = self.prs.read(cx);
            let project = prs
                .project()
                .and_then(|project| self.cockpit.read(cx).project(project))
                .map(|project| SharedString::from(project.title.clone()));
            parts.extend(prs.head(project));
        } else if !self.empty_board_shown(cx) {
            parts.extend(self.solo_head(cx).into_iter().flatten());
        }
        let menu_thread = self
            .focused_thread(cx)
            .filter(|_| !self.empty_board_shown(cx) && !self.destination_shown());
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
            .absolute()
            .top(px(theme::WINDOW_PAD))
            .left(px(self.card_left()))
            .right(px(self.view_head_end(cx)))
            .h(px(theme::HEAD))
            .flex()
            .items_center()
            .gap(px(theme::S2))
            .pl(px(self.view_head_pad_l()))
            .pr(px(theme::S4))
            .font_family(theme::FONT_UI)
            .text_size(px(theme::T_MD))
            .font_weight(theme::W_BODY)
            .line_height(px(theme::LH_LG))
            .whitespace_nowrap()
            .children(parts)
            .children(self.head_tools(cx))
            .into_any_element()
    }

    /// Where the view head ends, in from the window's right edge: the
    /// board's edge, or — with no Panel, on Windows — short of the caption
    /// buttons.
    fn view_head_end(&self, cx: &gpui::App) -> f32 {
        let right = self.board_right(cx);
        if self.panel_drawn_pane(cx).is_none() && ferrite_ui::frame::CUSTOM {
            right.max(super::panel::tools_inset())
        } else {
            right
        }
    }

    /// The head's padding at its start: `S6`, or clear of the history
    /// arrows while the folded sidebar leaves them over the card.
    fn view_head_pad_l(&self) -> f32 {
        let arrows_end = theme::HISTORY_X + 2.0 * theme::CTL;
        theme::S6.max(arrows_end + theme::S4 - self.card_left())
    }

    /// The history arrows, over the window's drag strip so they take their
    /// presses: at the right end of the sidebar's head (its slot,
    /// `nav::head`, holds their room), riding its edge as it slides; over
    /// the card's head while the sidebar is folded.
    pub(super) fn history_arrows_element(&self, cx: &mut Context<Self>) -> AnyElement {
        let row = div()
            .absolute()
            .top(px(theme::WINDOW_PAD))
            .h(px(theme::HEAD))
            .flex()
            .items_center();
        let row = if self.columns.nav_folded() {
            row.left(px(theme::HISTORY_X))
        } else {
            row.left_0().w(px(self.nav_width() - theme::S4)).justify_end()
        };
        row.child(self.history_arrows(cx)).into_any_element()
    }

    /// Back and forward (`history`), each disabled at its end. Its tooltip
    /// names the chord, as Claude's `Back ⌘[` does.
    pub(super) fn history_arrows(&self, cx: &mut Context<Self>) -> AnyElement {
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
            .into_any_element()
    }

    /// Whether the head shows its tools: for a Thread, not a draft or the
    /// empty board.
    fn panel_toggle_shown(&self, cx: &gpui::App) -> bool {
        !self.empty_board_shown(cx) && !self.destination_shown() && self.focused_thread(cx).is_some()
    }

    /// The Factory's breadcrumb: its Project, `Factory`, then the Task
    /// whose panel is on screen.
    fn factory_head(&self, cx: &gpui::App) -> Vec<AnyElement> {
        let (Some(project), Some(view)) = (self.factory_project(), self.factory()) else {
            return Vec::new();
        };
        let surface = view.read(cx).surface();
        let project = self
            .cockpit
            .read(cx)
            .project(project)
            .map(|project| SharedString::from(project.title.clone()))
            .unwrap_or_else(|| "Project".into());
        let crumb = |text: SharedString, current: bool| {
            div()
                .flex_shrink_0()
                .when(current, |crumb| crumb.font_weight(theme::W_LABEL))
                .text_color(rgb(if current { theme::TEXT } else { theme::TEXT_3 }))
                .child(text)
        };
        let task = self
            .open_task_now(cx)
            .filter(|_| surface == Surface::Board);
        let mut crumbs = vec![
            crumb(project, false).into_any_element(),
            separator(),
            crumb("Factory".into(), task.is_none())
                .debug_selector(|| "view-head-factory".into())
                .into_any_element(),
        ];
        if let Some(task) = task {
            crumbs.push(separator());
            crumbs.push(
                crumb(task.title.clone().into(), true)
                    .debug_selector(|| "view-head-task".into())
                    .flex_shrink(1.)
                    .min_w_0()
                    .truncate()
                    .into_any_element(),
            );
        }
        vec![breadcrumb(crumbs)]
    }

    /// The head's tools at its right end (ADR 0039): the details card's
    /// toggle and the Panel's, each pressed while its column shows.
    fn head_tools(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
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

    /// Solo: the breadcrumb, `/` between its items — the Project (a click
    /// starts a new Thread in it), a side chat's parent Thread, then the
    /// Thread's title; or, while the Pane shows a subagent, the Thread's
    /// title as a crumb back to it and the agent's name.
    fn solo_head(&self, cx: &mut Context<Self>) -> Option<Vec<AnyElement>> {
        let thread = self.focused_thread(cx)?;
        let mut crumbs = Vec::new();
        if let Some(project) = self.head_project(thread, cx) {
            crumbs.extend([project, separator()]);
        }
        let parent = self.panel.side_chat.read(cx).owner_of(thread);
        if let Some(parent) = parent {
            crumbs.extend([self.head_parent(parent, cx), separator()]);
        }
        match self.shown_agent(thread, cx) {
            Some(agent) => crumbs.extend([self.head_thread(thread, cx), separator(), agent_title(agent)]),
            None => crumbs.push(self.view_title(thread, cx)),
        }
        let mut parts = vec![breadcrumb(crumbs)];
        if let Some(parent) = parent {
            parts.push(
                div()
                    .flex_1()
                    .h_full()
                    .child(self.parent_room_probe(parent, cx))
                    .into_any_element(),
            );
        }
        Some(parts)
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

    /// A side chat's parent Thread, a crumb: a click opens it. While the
    /// row overflows it collapses to a literal `...`, its room measured as
    /// the row's width changes (`ParentRoom`); its tooltip keeps the whole
    /// title.
    fn head_parent(&self, parent: ThreadKey, cx: &mut Context<Self>) -> AnyElement {
        let title = self.facts.name(parent).clone();
        let mut room = self.head_parent_room.get();
        room.collapsed = room.collapses(self.parent_title_w(parent, cx));
        self.head_parent_room.set(room);
        let shown = if room.collapsed {
            div()
                .debug_selector(|| "view-head-parent-collapsed".into())
                .child("...")
        } else {
            div().min_w_0().truncate().child(title.clone())
        };
        let probe = self.head_parent_room.clone();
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
        .child(shown)
        .child(
            gpui::canvas(
                move |bounds, _, _| {
                    let mut room = probe.get();
                    room.parent = f32::from(bounds.size.width);
                    probe.set(room);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .into_any_element()
    }

    /// The parent's title drawn whole, as wide as the head would draw it.
    fn parent_title_w(&self, parent: ThreadKey, cx: &gpui::App) -> f32 {
        let title = self.facts.name(parent);
        ferrite_nav::Measure::Text(cx, self.nav_expanded_width())
            .ui(title.as_ref(), theme::T_MD, theme::W_BODY)
            .min(theme::CRUMB_MAX_W)
    }

    /// The head's spare width after the breadcrumb, laid out: once it says
    /// the parent should show otherwise than it does, the frame is drawn
    /// again.
    fn parent_room_probe(&self, parent: ThreadKey, cx: &gpui::App) -> impl IntoElement {
        let need = self.parent_title_w(parent, cx);
        let probe = self.head_parent_room.clone();
        gpui::canvas(
            move |bounds, window, _| {
                let mut room = probe.get();
                room.spare = Some(f32::from(bounds.size.width));
                probe.set(room);
                if room.collapses(need) != room.collapsed {
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .size_full()
    }

    /// The Thread's title, the breadcrumb's current item at `W_LABEL` in
    /// `TEXT`, at least `VIEW_TITLE_MIN_W`: the door to the Thread's menu,
    /// which a press hangs under it; a double-click renames it in place.
    fn view_title(&self, thread: ThreadKey, cx: &mut Context<Self>) -> AnyElement {
        if let Some((RenameTarget::ViewTitle(editing), editor)) = self.rename.shown() {
            if editing == thread {
                return rename_field(editor.clone(), true)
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
    Door::new(MenuTarget::Thread(key), Edge::Left)
}

/// The breadcrumb: its items `S2` apart, giving way before the tools.
fn breadcrumb(crumbs: Vec<AnyElement>) -> AnyElement {
    div()
        .debug_selector(|| "view-breadcrumb".into())
        .flex()
        .flex_shrink(1.)
        .min_w_0()
        .items_center()
        .gap(px(theme::S2))
        .children(crumbs)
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

/// A subagent's name, the title while its Pane shows it.
fn agent_title(name: SharedString) -> AnyElement {
    div()
        .debug_selector(|| "view-head-agent".into())
        .flex_shrink(1.)
        .min_w(px(theme::VIEW_TITLE_MIN_W))
        .truncate()
        .font_weight(theme::W_LABEL)
        .text_color(rgb(theme::TEXT))
        .child(name)
        .into_any_element()
}

/// The breadcrumb parent's room as the last frame laid it out.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ParentRoom {
    /// The parent's width, and the head's spare width after the row (none
    /// before the row is first laid out).
    parent: f32,
    spare: Option<f32>,
    /// The parent shows as `...`.
    collapsed: bool,
}

impl ParentRoom {
    /// Whether a parent whose whole title is `need` wide shows as `...`:
    /// once the row has no spare width (it overflows), and until the spare
    /// width would hold the whole title with `S4` to
    /// spare, so a measure a hair off never sets it flickering.
    fn collapses(self, need: f32) -> bool {
        let Some(spare) = self.spare else {
            return false;
        };
        if self.collapsed {
            self.parent + spare < need + theme::S4
        } else {
            spare <= 0.
        }
    }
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

#[cfg(test)]
mod tests {
    use super::ParentRoom;
    use ferrite_ui::theme::S4;

    /// T3's breadcrumb parent: whole while the row has room, a literal
    /// `...` once it overflows, whole again only when the row would hold
    /// the whole title (and its slack), so it never flickers at the edge.
    #[test]
    fn the_breadcrumb_parent_collapses_while_the_row_overflows() {
        let need = 120.;
        let room = |parent: f32, spare: f32, collapsed: bool| ParentRoom {
            parent,
            spare: Some(spare),
            collapsed,
        };
        assert!(!ParentRoom::default().collapses(need), "before any layout: whole");
        assert!(!room(need, 40., false).collapses(need), "room: whole");
        assert!(room(60., 0., false).collapses(need), "overflowing: `...`");
        assert!(room(14., 100., true).collapses(need), "not yet room for it all");
        assert!(
            !room(14., need - 14. + S4, true).collapses(need),
            "room again: whole"
        );
    }
}

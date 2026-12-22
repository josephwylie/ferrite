//! The Panel's head row and its empty body (ADR 0039): one strip of Surface
//! tabs, the `+` after the last, and maximize at the row's end.
//!
//! A tab is the shared `controls::tab`: its Surface's icon, its title cut at
//! `SURFACE_TAB_MAX_W`, and a × (at the shown tab's end; in the icon's place
//! under the pointer on any other). The shown one carries the selection.
//! Short of room, the others' titles give way down to `TAB_MIN_W`
//! before the strip scrolls. A middle click closes a tab too; a right click opens its menu (Close, Close others,
//! Close to the right, Close all, Maximize panel or Restore panel size,
//! and a File's Copy path). Dragged
//! sideways past `S3` and let go over another tab, it moves there; a
//! shorter move is still a click. On overflow a chevron stands at each end
//! with more to show, easing by `tab_scroll_step` (snapping under reduced
//! motion); the wheel's turn scrolls them sideways; the shown tab is
//! scrolled into view.
//!
//! The `+` menu and "Open a surface" list the same openers (`Opener`), each
//! with its letter; one that cannot run here is dimmed and says why.

use super::*;
use crate::cockpit::menu_button::{Door, Edge};
use ferrite_ui::tab_scroll::{self, Side};
use ferrite_ui::components::{IconSize, Tip as _};
use ferrite_ui::icons;

/// The least a tab not shown gives way to: its icon and two letters.
const TAB_MIN_W: f32 = 2.0 * ferrite_ui::theme::CTL;

/// One row of the `+` menu and of "Open a surface", in T3's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opener {
    Browser,
    Terminal,
    Files,
    Changes,
    PullRequest,
    SideChat,
    Background,
    Overview,
}

impl Opener {
    pub(crate) const ALL: [Self; 8] = [
        Self::Browser,
        Self::Terminal,
        Self::Files,
        Self::Changes,
        Self::PullRequest,
        Self::SideChat,
        Self::Background,
        Self::Overview,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Browser => "Browser",
            Self::Terminal => "Terminal",
            Self::Files => "Files",
            Self::Changes => "Changes",
            Self::PullRequest => "Pull request",
            Self::SideChat => "Side chat",
            Self::Background => "Background",
            Self::Overview => "Overview",
        }
    }

    /// The bare letter that picks the row while its list is up.
    pub(crate) fn letter(self) -> &'static str {
        match self {
            Self::Browser => "B",
            Self::Terminal => "T",
            Self::Files => "F",
            Self::Changes => "D",
            Self::PullRequest => "P",
            Self::SideChat => "S",
            Self::Background => "G",
            Self::Overview => "O",
        }
    }
}

/// A tab's debug name: its kind, and for a resource what it shows.
pub(crate) fn surface_selector(id: &SurfaceId) -> String {
    match id {
        SurfaceId::Overview => "panel-tab-Overview".into(),
        SurfaceId::Changes => "panel-tab-Changes".into(),
        SurfaceId::Files => "panel-tab-Files".into(),
        SurfaceId::Background => "panel-tab-Background".into(),
        SurfaceId::Browser => "panel-tab-Browser".into(),
        SurfaceId::File(path) => format!(
            "panel-tab-File-{}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ),
        SurfaceId::Terminal(number) => format!("panel-tab-Terminal-{number}"),
        SurfaceId::SideChat(tab) => format!("panel-tab-SideChat-{tab}"),
        SurfaceId::PullRequest(number) => format!("panel-tab-PullRequest-{number}"),
    }
}

/// A tab's icon: its Surface's kind.
fn surface_glyph(id: &SurfaceId) -> &'static str {
    match id {
        SurfaceId::Overview => icons::LIST,
        SurfaceId::Changes => icons::DIFF,
        SurfaceId::Files => icons::FOLDER,
        SurfaceId::Background => icons::LAYERS,
        SurfaceId::File(_) => icons::FILE,
        SurfaceId::Browser => icons::GLOBE,
        SurfaceId::Terminal(_) => icons::TERMINAL,
        SurfaceId::SideChat(_) => icons::MESSAGES_SQUARE,
        SurfaceId::PullRequest(_) => icons::GIT_PULL_REQUEST,
    }
}

impl CockpitView {
    /// Why `opener` cannot run for `thread` now (the row stays, dimmed,
    /// saying so), or None.
    pub(crate) fn opener_unavailable(
        &self,
        thread: ThreadKey,
        opener: Opener,
        cx: &gpui::App,
    ) -> Option<&'static str> {
        let checkout = self.thread_path(thread, cx).is_some();
        match opener {
            Opener::Terminal | Opener::Files if !checkout => Some("Needs a checkout"),
            Opener::Changes if !checkout => Some("Needs a checkout"),
            Opener::PullRequest if self.facts.pr(thread).is_none() => {
                Some("No pull request on this branch")
            }
            Opener::SideChat
                if self
                    .cockpit
                    .read(cx)
                    .thread(thread)
                    .is_none_or(|open| transcript_glue::rewind_gate(&open).is_none()) =>
            {
                Some("Its agent cannot start a side chat")
            }
            _ => None,
        }
    }

    /// A row of the `+` menu or of "Open a surface": its Surface opens in
    /// `thread`'s Panel. Nothing for a row that cannot run.
    pub(crate) fn run_opener(&mut self, thread: ThreadKey, opener: Opener, cx: &mut Context<Self>) {
        if self.opener_unavailable(thread, opener, cx).is_some() {
            return;
        }
        match opener {
            Opener::Browser => self.open_browser(thread, cx),
            Opener::Terminal => self.new_terminal_surface(thread, cx),
            Opener::Files => self.upsert_surface(thread, SurfaceId::Files, cx),
            Opener::Changes => self.upsert_surface(thread, SurfaceId::Changes, cx),
            Opener::PullRequest => self.open_pr_surface(thread, cx),
            Opener::SideChat => self.open_side_chat(thread, cx),
            Opener::Background => self.open_background(thread, cx),
            Opener::Overview => self.open_panel(thread, cx),
        }
    }

    /// The `+` menu's rows (the prototype's `add` float): every opener by
    /// its name alone, its letter at the row's end, an unavailable one
    /// disabled with its reason.
    pub(in crate::cockpit) fn surface_menu_rows(
        &self,
        thread: ThreadKey,
        cx: &gpui::App,
    ) -> Vec<Option<(menu::Item, MenuVerb)>> {
        Opener::ALL
            .into_iter()
            .map(|opener| {
                let mut item = menu::Item::new(opener.label()).shortcut(opener.letter());
                if let Some(why) = self.opener_unavailable(thread, opener, cx) {
                    item.disabled = true;
                    item.why = Some(why.into());
                }
                Some((item, MenuVerb::OpenSurface(opener)))
            })
            .collect()
    }

    /// A tab's right-click menu: its closes, each disabled where it would
    /// close nothing, a File's path first.
    pub(in crate::cockpit) fn surface_tab_rows(
        &self,
        thread: ThreadKey,
        at: usize,
    ) -> Vec<Option<(menu::Item, MenuVerb)>> {
        let Some(state) = self.panel.surfaces.get(thread) else {
            return Vec::new();
        };
        let count = state.tabs.len();
        let row = |label: SharedString, verb: MenuVerb, enabled: bool| {
            let mut item = menu::Item::new(label);
            item.disabled = !enabled;
            Some((item, verb))
        };
        let mut rows = Vec::new();
        if let Some(SurfaceId::File(_)) = state.tabs.get(at) {
            rows.push(row("Copy path".into(), MenuVerb::CopyPath, true));
            rows.push(None);
        }
        let close = match state.tabs.get(at).map(|id| id.lifecycle().close) {
            Some(Close::End(what)) => format!("End {what}").into(),
            _ => "Close".into(),
        };
        rows.extend([
            row(close, MenuVerb::CloseSurface, at < count),
            row(
                "Close others".into(),
                MenuVerb::CloseOtherSurfaces,
                count > 1,
            ),
            row(
                "Close to the right".into(),
                MenuVerb::CloseSurfacesRight,
                at + 1 < count,
            ),
            row("Close all".into(), MenuVerb::CloseAllSurfaces, count > 0),
            None,
            row(
                if state.maximized { "Restore panel size" } else { "Maximize panel" }.into(),
                MenuVerb::TogglePanelMaximized,
                true,
            ),
        ]);
        rows
    }

    /// A tab menu's verb, on the tab it opened on.
    pub(in crate::cockpit) fn run_surface_tab_verb(
        &mut self,
        thread: ThreadKey,
        at: usize,
        verb: MenuVerb,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self
            .panel
            .surfaces
            .get(thread)
            .and_then(|state| state.tabs.get(at))
            .cloned()
        else {
            return;
        };
        match verb {
            MenuVerb::CloseSurface => self.close_surface(thread, &id, cx),
            MenuVerb::CloseOtherSurfaces => {
                self.close_surfaces(thread, CloseSelection::Others(id), cx)
            }
            MenuVerb::CloseSurfacesRight => {
                self.close_surfaces(thread, CloseSelection::Right(id), cx)
            }
            MenuVerb::CloseAllSurfaces => {
                self.close_surfaces(thread, CloseSelection::All, cx)
            }
            MenuVerb::TogglePanelMaximized => self.toggle_panel_maximized(thread, cx),
            MenuVerb::CopyPath => {
                if let SurfaceId::File(path) = &id {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
                }
            }
            _ => {}
        }
    }

    /// A tab's title (T3's `surfaceTitle`): the singletons' names, a file's
    /// name (a command's own), the first shell's `Terminal` and the later
    /// ones' `Terminal N`, the side chat's title.
    fn surface_title(&self, thread: ThreadKey, id: &SurfaceId, cx: &gpui::App) -> SharedString {
        match id {
            SurfaceId::Overview => "Overview".into(),
            SurfaceId::Changes => "Changes".into(),
            SurfaceId::Files => "Files".into(),
            SurfaceId::Background => "Background".into(),
            SurfaceId::Browser => "Browser".into(),
            SurfaceId::File(path) => self.file_surface_title(thread, path, cx),
            SurfaceId::Terminal(1) => "Terminal".into(),
            SurfaceId::Terminal(number) => format!("Terminal {number}").into(),
            SurfaceId::SideChat(tab) => self.panel.side_chat.read(cx).title(thread, *tab),
            SurfaceId::PullRequest(number) => format!("#{number}").into(),
        }
    }

    /// The head row: `HEAD` high, `S4` in, the
    /// tabs `S1` apart in a strip that scrolls sideways, the `+` after it,
    /// then maximize at the row's end. The gaps drag the window.
    pub(super) fn surface_head(&self, thread: ThreadKey, cx: &mut Context<Self>) -> Div {
        use ferrite_ui::theme::*;
        let state = self.panel.surfaces.get(thread);
        let tabs: Vec<SurfaceId> = match state {
            Some(state) => state.tabs.clone(),
            None => vec![SurfaceId::Overview],
        };
        let active = self.active_surface(thread);
        let maximized = state.is_some_and(|state| state.maximized);
        // The scroll's own children, so `reveal` finds each by its index.
        let strip: Vec<AnyElement> = tabs
            .iter()
            .enumerate()
            .map(|(at, id)| self.surface_tab(thread, at, id, active.as_ref() == Some(id), cx))
            .collect();
        // Built before maximize: the keyboard's stops run in build order.
        let plus = self.surface_plus(thread, cx);
        // Each face its own id: a tooltip shown before the toggle belongs to
        // the old face and goes with it, not left reading the old label.
        let (id, glyph, name) = if maximized {
            ("panel-restore", icons::MINIMIZE, "Restore panel size")
        } else {
            ("panel-maximize", icons::MAXIMIZE, "Maximize panel")
        };
        let semantics = Semantics::button(name);
        let handle = self.panel.focus.register(PanelControl::Maximize, semantics.clone(), cx);
        let maximize = controls::icon_stop(id, glyph, IconSize::Standard, &handle, &semantics, cx)
            .occlude()
            .tip(name)
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                view.toggle_panel_maximized(thread, cx);
            }));
        let scroll = &self.panel.tabs_scroll;
        scroll.settle(cx);
        let chevron = |side: Side| {
            tab_scroll::chevron(
                "panel-tabs",
                side,
                scroll,
                cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    view.panel.tabs_scroll.ease(side, cx);
                    cx.notify();
                }),
                cx,
            )
        };
        div()
            .debug_selector(|| "panel-head".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(S1))
            .h(px(HEAD))
            .pl(px(S4))
            .pr(px(S4 + CAPTION_ALLOWANCE))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(S1))
                    .children(chevron(Side::Left))
                    .child(
                        // As wide as the tabs and no wider, so the `+`
                        // after it follows the last tab until they overflow.
                        div()
                            .id("panel-tab-scroll")
                            .debug_selector(|| "panel-tabs".into())
                            .flex()
                            .items_center()
                            .gap(px(S1))
                            .min_w_0()
                            .overflow_x_scroll()
                            .track_scroll(&**scroll)
                            // The wheel's vertical turn scrolls the tabs sideways.
                            .on_scroll_wheel(cx.listener(
                                |view, event: &gpui::ScrollWheelEvent, window, cx| {
                                    if view.panel.tabs_scroll.wheel(event, window) {
                                        cx.notify();
                                    }
                                },
                            ))
                            .children(strip),
                    )
                    .children(chevron(Side::Right))
                    .child(plus),
            )
            .child(maximize)
    }

    /// Whether the strip is mid-ease: the frame must be drawn again.
    pub(in crate::cockpit) fn tabs_scrolling(&self, cx: &gpui::App) -> bool {
        self.panel.tabs_scroll.running(cx) || self.tools.files.read(cx).tabs_scrolling(cx)
    }

    /// One tab (see the module doc).
    fn surface_tab(
        &self,
        thread: ThreadKey,
        at: usize,
        id: &SurfaceId,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use ferrite_ui::components::ContextPress as _;
        use ferrite_ui::theme::*;
        let element = gpui::ElementId::from(SharedString::from(format!("panel-tab-{at}")));
        let selector = surface_selector(id);
        let pressed = id.clone();
        let middle = id.clone();
        let held = id.clone();
        let control = PanelControl::Tab(id.clone());
        let title = self.surface_title(thread, id, cx);
        let semantics = Semantics::tab(title.clone(), active);
        let handle = self.panel.focus.register(control.clone(), semantics.clone(), cx);
        let group = SharedString::from(format!("panel-tab-{at}"));
        let close = self.surface_tab_close(thread, at, id, &title, cx);
        let icon = div()
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(CTL_XS));
        let glyph = icons::icon(surface_glyph(id), ICON_SM, TEXT_3);
        let name = div().min_w_0().max_w(px(SURFACE_TAB_MAX_W)).truncate().child(title.clone());
        let label = div().flex().items_center().min_w_0();
        let label = if active {
            label.child(icon.child(glyph.text_color(rgb(TEXT)))).child(name).child(close)
        } else {
            let close = div()
                .absolute()
                .inset_0()
                .invisible()
                .group_hover(group.clone(), |close| close.visible())
                .child(close);
            let glyph = div().group_hover(group.clone(), |glyph| glyph.invisible()).child(glyph);
            label.child(icon.child(glyph).child(close)).child(name)
        };
        let view = cx.entity().downgrade();
        ferrite_ui::controls::tab(element, label, active, cx)
            .debug_selector(move || selector.clone())
            .group(group)
            .px(px(S2))
            .when(active, |tab| tab.flex_shrink_0())
            .when(!active, |tab| tab.flex_shrink_1().min_w(px(TAB_MIN_W)))
            .occlude()
            .tip(title)
            .map(|tab| controls::button_stop(tab, &handle, &semantics))
            .child(self.panel.focus.measured(control))
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                view.activate_surface(thread, &pressed, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, _| {
                    view.press_surface_tab(thread, held.clone(), f32::from(event.position.x));
                }),
            )
            // A tab occludes the root, whose move would otherwise track
            // the drag.
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                view.panel_pointer_moved(event.position, event.dragging(), cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |view, _: &MouseUpEvent, _, cx| {
                    view.drop_surface_tab(thread, at, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    view.close_surface(thread, &middle, cx);
                }),
            )
            .context_press(move |position, _, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.open_context_menu(MenuTarget::SurfaceTab { thread, at }, position, cx);
                });
            })
            .into_any_element()
    }

    /// The × of tab `at`. A press on it neither shows the tab nor drags it.
    fn surface_tab_close(
        &self,
        thread: ThreadKey,
        at: usize,
        id: &SurfaceId,
        title: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let closed = id.clone();
        div()
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                ferrite_ui::components::icon_button(
                    format!("panel-tab-close-{at}"),
                    icons::CLOSE,
                    IconSize::Inline,
                    format!("Close {title}"),
                    cx,
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    view.close_surface(thread, &closed, cx);
                })),
            )
    }

    /// The `+` after the last tab: the opener menu under it.
    fn surface_plus(&self, thread: ThreadKey, cx: &mut Context<Self>) -> AnyElement {
        let semantics = Semantics::button("Open a surface");
        let handle = self.panel.focus.register(PanelControl::Plus, semantics.clone(), cx);
        let plus =
            controls::icon_stop("panel-plus", icons::PLUS, IconSize::Standard, &handle, &semantics, cx)
                .occlude()
                .child(self.panel.focus.measured(PanelControl::Plus));
        self.doors()
            .button(plus, plus_door(thread), "Open a surface", cx)
            .into_any_element()
    }

    /// The `+ menu` command: the focused Thread's Panel opens with its
    /// opener menu up under the head's left end.
    pub(in crate::cockpit) fn open_surface_menu(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.focused_thread(cx) else {
            return;
        };
        if !self.panel_open(thread) {
            self.apply_surface(thread, SurfaceAction::SetOpen(true));
        }
        let window = self.panel.window_w;
        let left = window - self.panel_target_w(cx) + ferrite_ui::theme::S4;
        let at = gpui::point(px(left), px(ferrite_ui::theme::HEAD));
        self.open_context_menu_at(
            MenuTarget::SurfaceMenu(thread),
            at,
            gpui::Anchor::TopLeft,
            None,
            cx,
        );
    }

    /// "Open a surface": the Panel with no tab shown, a group of the `+`
    /// menu's rows, each its label and letter; a bare letter, the arrows
    /// and ⏎ work while it holds the keyboard.
    pub(super) fn surface_empty(&self, thread: ThreadKey, cx: &mut Context<Self>) -> AnyElement {
        use ferrite_ui::theme::*;
        let highlight = self.panel.empty_highlight;
        let rows = Opener::ALL.into_iter().enumerate().map(|(at, opener)| {
            let why = self.opener_unavailable(thread, opener, cx);
            let id = SharedString::from(format!("panel-open-{}", opener.letter()));
            let selector = id.to_string();
            let label = div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(why.is_some(), |label| label.text_color(rgb(TEXT_3)))
                .child(opener.label());
            let letter = div()
                .flex_shrink_0()
                .font_family(FONT_CODE)
                .font_weight(W_CODE)
                .text_size(px(T_XS))
                .text_color(rgb(TEXT_3))
                .child(opener.letter());
            ferrite_ui::components::row_button(id, div().flex().flex_1().child(label).child(letter), highlight == at, cx)
                .debug_selector(move || selector.clone())
                .when_some(why, |row, why| row.tip(why))
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    view.run_opener(thread, opener, cx);
                }))
        });
        div()
            .id("panel-empty")
            .debug_selector(|| "panel-empty".into())
            .key_context(ferrite_ui::keymap::PANEL_EMPTY)
            .track_focus(&self.panel.empty_focus)
            // T3's empty panel is the Panel's focus target: a press in it
            // takes the keyboard from the Composer, so its letters work.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&view.panel.empty_focus, cx);
                }),
            )
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .on_key_down(cx.listener(move |view, event: &gpui::KeyDownEvent, _, cx| {
                if view.surface_empty_key(thread, &event.keystroke, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(
                ferrite_ui::group::groups()
                    .w_full()
                    .child(ferrite_ui::group::group("panel-empty-list", "Open a surface", None).children(rows)),
            )
            .into_any_element()
    }

    /// A key in "Open a surface": a letter fires its row (an unavailable
    /// one not), ↑↓←→ move the highlight round, ⏎ fires it.
    pub(in crate::cockpit) fn surface_empty_key(
        &mut self,
        thread: ThreadKey,
        keystroke: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        let count = Opener::ALL.len();
        let at = self.panel.empty_highlight;
        match keystroke.key.as_str() {
            "down" | "right" => self.panel.empty_highlight = (at + 1) % count,
            "up" | "left" => self.panel.empty_highlight = (at + count - 1) % count,
            "enter" => self.run_opener(thread, Opener::ALL[at % count], cx),
            key => {
                let Some(opener) = Opener::ALL
                    .into_iter()
                    .find(|opener| opener.letter().eq_ignore_ascii_case(key))
                else {
                    return false;
                };
                self.run_opener(thread, opener, cx);
            }
        }
        cx.notify();
        true
    }
}

/// The `+`'s menu, hung from its left edge.
pub(super) fn plus_door(thread: ThreadKey) -> Door {
    Door::new(MenuTarget::SurfaceMenu(thread), Edge::Left)
}

//! The permission menu, the prototype's mode float: the `Permissions`
//! heading and its ⇧⇥, a row per Session permission mode (the one in force
//! selected and checked), what each does its tooltip. The footer's mode
//! chip opens it over itself as a popup.
//! A pick sends the native `SetPermissionMode` (`request_mode`) and shuts
//! it; ⇧⇥ still cycles the modes without it. It gets no view (ADR 0041,
//! What does not get a view): the slot holds all it keeps (`Popup::Mode`),
//! and it is drawn from what the root reads of the Session
//! (`ModeSegments`).

use super::*;
use ferrite_ui::theme::*;

/// Whose permission menu is open: a live Thread's Session or a draft before
/// its first send.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ModeTarget {
    Thread { thread: ThreadKey, generation: u64 },
    Draft(ferrite_core::roster::DraftId),
}

/// The open menu: the Session or draft it is on.
pub(super) struct ModeMenu {
    pub(super) target: ModeTarget,
}

impl ModeMenu {
    pub(super) fn thread(thread: ThreadKey, generation: u64) -> Self {
        Self {
            target: ModeTarget::Thread { thread, generation },
        }
    }

    pub(super) fn draft(draft: ferrite_core::roster::DraftId) -> Self {
        Self {
            target: ModeTarget::Draft(draft),
        }
    }

    pub(super) fn pane(&self) -> PaneIdentity {
        match self.target {
            ModeTarget::Thread { thread, .. } => PaneIdentity::Thread(thread),
            ModeTarget::Draft(id) => PaneIdentity::Draft(id),
        }
    }
}

impl CockpitView {
    /// Open the permission menu on `thread`'s Session, or shut it.
    pub(super) fn toggle_mode_menu(&mut self, thread: ThreadKey, generation: u64, cx: &mut Context<Self>) {
        self.toggle_mode_target(ModeTarget::Thread { thread, generation }, cx);
    }

    /// Open the permission menu on draft `draft`, or shut it.
    pub(super) fn toggle_draft_mode_menu(
        &mut self,
        draft: ferrite_core::roster::DraftId,
        cx: &mut Context<Self>,
    ) {
        self.toggle_mode_target(ModeTarget::Draft(draft), cx);
    }

    fn toggle_mode_target(&mut self, target: ModeTarget, cx: &mut Context<Self>) {
        if self.mode_menu().is_some_and(|open| open.target == target) {
            self.close_popup(cx);
        } else {
            self.show_popup(Popup::Mode(ModeMenu { target }), cx);
        }
    }

    /// The menu over its chip, from the chip's left.
    pub(super) fn mode_menu_element(
        &self,
        menu: &ModeMenu,
        face: popups::Face,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let trigger = self.hang_from(&ferrite_pane::cell::mode_chip_trigger(menu.pane()), window)?;
        let surface = self.mode_menu_surface(menu, cx)?;
        Some(
            anchored()
                .anchor(gpui::Anchor::BottomLeft)
                .position(gpui::point(trigger.left(), trigger.top() - px(S3)))
                .snap_to_window_with_margin(px(WINDOW_PAD))
                .child(self.popup_face(face, "mode-menu-in", surface, ferrite_ui::motion::Opens::Up, cx))
                .into_any_element(),
        )
    }

    /// The menu for `menu`'s Session or draft, none once it has gone.
    fn mode_menu_surface(&self, menu: &ModeMenu, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let segments = match menu.target {
            ModeTarget::Thread { thread, generation } => {
                ModeSegments::of_thread(thread, generation, &self.cockpit.read(cx).thread(thread)?)?
            }
            ModeTarget::Draft(id) => {
                let index = self.index_of(PaneIdentity::Draft(id))?;
                let draft = self.panes[index].read(cx).draft()?;
                let machine = draft.binding.project().machine();
                let provider = draft.binding.provider().provider;
                let current = draft
                    .binding
                    .permission_mode()
                    .unwrap_or_else(|| self.permission_mode_for(machine, provider, cx))
                    .to_string();
                ModeSegments::of_draft(id, provider, current)
            }
        };
        Some(segments.render(cx))
    }
}

/// The menu as it reads: the Session's or provider's modes in Claude's order
/// (`Auto` first) and the mode in force.
struct ModeSegments {
    target: ModeTarget,
    modes: Vec<ferrite_core::PermissionModeChoice>,
    current: String,
}

impl ModeSegments {
    fn of_thread(thread: ThreadKey, generation: u64, open: &ThreadView) -> Option<Self> {
        if open.generation() != generation {
            return None;
        }
        let mut modes = open.permission_modes();
        modes.sort_by_key(|choice| choice.value != "auto");
        Some(Self {
            target: ModeTarget::Thread { thread, generation },
            current: open.permission_mode().unwrap_or("default").to_string(),
            modes,
        })
    }

    fn of_draft(
        draft: ferrite_core::roster::DraftId,
        provider: Provider,
        current: String,
    ) -> Self {
        let mut modes = ferrite_core::runtime_mode::permission_modes(provider);
        modes.sort_by_key(|choice| choice.value != "auto");
        Self {
            target: ModeTarget::Draft(draft),
            current,
            modes,
        }
    }

    fn render(self, cx: &mut Context<CockpitView>) -> Stateful<Div> {
        let Self {
            target,
            modes,
            current,
        } = self;
        let mut menu = ferrite_ui::components::floating_surface()
            .id("mode-menu")
            .debug_selector(|| "mode-menu".into())
            .w(px(CHIP_MENU_W))
            .child(
                ferrite_ui::menu::section("Permissions", None, None)
                    .child(ferrite_ui::menu::key_label(&ferrite_ui::components::spell_chord("shift-tab")).flex_shrink_0()),
            );
        for (at, choice) in modes.iter().enumerate() {
            let value = choice.value.clone();
            let checked = value == current;
            let selector = format!("mode-segment-{at}");
            let item = ferrite_ui::components::MenuItem::new(pane::permission_mode_label(&value, &modes))
                .checked(checked);
            menu = menu.child(
                ferrite_ui::menu::item_row(SharedString::from(selector.clone()), &item, checked, false)
                    .debug_selector(move || selector.clone())
                    .when_some(ferrite_ui::theme::mode_note(&value), |row, note| {
                        row.tooltip(ferrite_ui::menu::tooltip(note))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            view.close_popup(cx);
                            match target {
                                ModeTarget::Thread { thread, generation } => {
                                    view.request_mode(thread, generation, value.clone(), window, cx);
                                }
                                ModeTarget::Draft(draft) => {
                                    view.request_draft_mode(draft, value.clone(), window, cx);
                                }
                            }
                            cx.notify();
                        }),
                    ),
            );
        }
        menu
    }
}

impl CockpitView {
    /// A pick of permission mode `mode` on a draft before its first send.
    /// Modes that stop asking (`theme::mode_stops_asking`) are confirmed
    /// first, as on a live Thread.
    pub(super) fn request_draft_mode(
        &mut self,
        draft: ferrite_core::roster::DraftId,
        mode: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let standing = self
            .index_of(PaneIdentity::Draft(draft))
            .and_then(|index| self.panes[index].read(cx).draft())
            .is_some_and(|binding| {
                let machine = binding.binding.project().machine();
                let provider = binding.binding.provider().provider;
                let current = binding
                    .binding
                    .permission_mode()
                    .unwrap_or_else(|| self.permission_mode_for(machine, provider, cx));
                current == mode
            });
        if standing || !ferrite_ui::theme::mode_stops_asking(&mode) {
            self.apply_draft_mode(draft, mode, cx);
            return;
        }
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            "Stop asking before changes?",
            Some("The agent will run commands and edit files without asking you first. Only do this in a folder you trust."),
            &["Turn on", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |view, cx| {
                    view.apply_draft_mode(draft, mode, cx);
                });
            }
        })
        .detach();
    }

    fn apply_draft_mode(
        &mut self,
        draft: ferrite_core::roster::DraftId,
        mode: String,
        cx: &mut Context<Self>,
    ) {
        let identity = PaneIdentity::Draft(draft);
        let Some(index) = self.index_of(identity) else {
            return;
        };
        let _ = self.panes[index]
            .update_draft(cx, |binding| binding.binding.choose_permission_mode(Some(mode)));
        self.keep_draft(identity, cx);
        self.notify_part(parts::Part::Pane(identity), cx);
    }

    /// A pick of permission mode `mode`. A mode that stops asking
    /// (`theme::mode_stops_asking`) is confirmed first, as Codex confirms
    /// Full access; any other goes at once.
    pub(super) fn request_mode(
        &mut self,
        thread: ThreadKey,
        generation: u64,
        mode: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let set = ferrite_core::SessionControl::SetPermissionMode { mode: mode.clone() };
        let standing = self
            .cockpit
            .read(cx)
            .thread(thread)
            .is_some_and(|open| open.permission_mode() == Some(mode.as_str()));
        if standing || !ferrite_ui::theme::mode_stops_asking(&mode) {
            self.run_session_control(thread, generation, set, cx);
            return;
        }
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            "Stop asking before changes?",
            Some("The agent will run commands and edit files without asking you first. Only do this in a folder you trust."),
            &["Turn on", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |view, cx| {
                    view.run_session_control(thread, generation, set, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

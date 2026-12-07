//! The nav's chrome, wired (`crate::chrome`): the search row — the inline
//! field and its results, Factory, the Filter menu (a Project to filter
//! by), Add project and New thread — the undo bar behind ⌘Z, and the foot
//! — Settings, Pull requests, Usage, free disk and the update door.

use ferrite_core::ThreadKey;
use ferrite_pane::composer::{Composer, Edited, Role};
use ferrite_ui::components::{icon_button, icon_button_as, icon_frame, IconSize, IconState};
use ferrite_ui::icons;
use ferrite_ui::theme::{ICON, MOTION_UNDO_NOTICE, NAV_UNDO_SHOWN_MS, TEXT};
use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, Focusable, MouseButton, MouseDownEvent,
    SharedString, Stateful, Window,
};

use super::{NavEvent, NavInputs, NavMenu, NavScreen, NavView};
use crate::{chrome, NavTooltip};

/// What the last Park or Snooze did, which ⌘Z takes back while its notice
/// stands.
#[derive(Clone, Debug, PartialEq)]
pub struct NavUndo {
    pub act: UndoAct,
    pub at: std::time::Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UndoAct {
    Parked(Vec<ThreadKey>),
    Snoozed(ThreadKey),
}

impl NavUndo {
    /// What was done.
    fn words(&self) -> SharedString {
        match self.act {
            UndoAct::Parked(_) => "Parked",
            UndoAct::Snoozed(_) => "Snoozed",
        }
        .into()
    }

    /// The bar's opacity at `now`: in over `UNDO_NOTICE`, out over it
    /// again before it goes.
    fn opacity(&self, now: std::time::Instant) -> f32 {
        let fade = std::time::Duration::from_millis(MOTION_UNDO_NOTICE.ms);
        let shown = std::time::Duration::from_millis(NAV_UNDO_SHOWN_MS);
        let since = now.saturating_duration_since(self.at);
        let left = shown.saturating_sub(since);
        let t = (since.as_secs_f32() / fade.as_secs_f32())
            .min(left.as_secs_f32() / fade.as_secs_f32())
            .clamp(0.0, 1.0);
        ferrite_ui::motion::UNDO_NOTICE.curve.eval(t)
    }
}

/// The search field's line.
pub(super) fn search_line(cx: &mut Context<NavView>) -> Entity<Composer> {
    let line = cx.new(Composer::new);
    line.update(cx, |line, cx| line.set_role(Role::Field(Some("NavSearch")), cx));
    cx.subscribe(&line, |nav, _, _: &Edited, cx| {
        nav.search_pick.set(None);
        nav.reveal.set(true);
        cx.notify();
    })
    .detach();
    line
}

impl NavView {
    /// The field holds text: the list gives way to its results.
    pub fn searching(&self, cx: &gpui::App) -> bool {
        !self.search.read(cx).text().trim().is_empty()
    }

    /// The Threads whose title holds the field's words, case aside: the
    /// list's, in its order, then the parked ones.
    pub fn search_matches<'a>(
        &self,
        state: &'a crate::NavState,
        cx: &gpui::App,
    ) -> Vec<&'a crate::ThreadRow> {
        let words = self.search.read(cx).text().trim().to_lowercase();
        state
            .open_rows()
            .chain(&state.parked)
            .filter(|row| row.name.to_lowercase().contains(&words))
            .collect()
    }

    /// Which of `matches` is highlighted, and so which ⏎ opens: the picked
    /// Thread's place now, wherever live updates have moved it. A Thread
    /// that has left the results, or none picked yet, falls to the first
    /// result, and that result is then the pick.
    fn search_cursor(&self, matches: &[&crate::ThreadRow]) -> Option<usize> {
        let at = self
            .search_pick
            .get()
            .and_then(|pick| matches.iter().position(|row| row.key == pick))
            .or((!matches.is_empty()).then_some(0))?;
        self.search_pick.set(Some(matches[at].key));
        Some(at)
    }

    /// The row under the head: the field, then Filter, Add project and
    /// New thread.
    pub(super) fn search_row(&self, inputs: &NavInputs, window: &Window, cx: &mut Context<Self>) -> Div {
        let empty = !self.searching(cx);
        let focused = self.search_focused(window, cx);
        let clear = (!self.search.read(cx).text().is_empty()).then(|| {
            chrome::search_clear(cx)
                .on_click(cx.listener(|nav, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    nav.clear_search(cx);
                }))
                .into_any_element()
        });
        let line = self.search.clone();
        let field = chrome::search_field(self.search.clone(), empty, focused, clear)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |nav, _: &MouseDownEvent, window, cx| {
                    nav.close_snooze(cx);
                    window.focus(&line.focus_handle(cx), cx);
                }),
            )
            .on_action(cx.listener(|nav, _: &crate::SearchNext, _, cx| nav.step_search(1, cx)))
            .on_action(cx.listener(|nav, _: &crate::SearchPrevious, _, cx| nav.step_search(-1, cx)))
            .on_action(cx.listener(|nav, _: &crate::Open, _, cx| nav.open_search_cursor(cx)))
            .on_action(cx.listener(|nav, _: &crate::CloseView, window, cx| {
                nav.clear_search(cx);
                window.blur(cx);
            }));
        let filter = self.door(
            chrome::filter_button(inputs.filtered.as_deref(), cx),
            NavMenu::Filter,
            "Filter by project",
            inputs,
            cx,
        );
        let factory = inputs.factory.map(|needs_you| {
            let shown = inputs.screen == Some(NavScreen::Factory);
            self.door(chrome::factory_button(needs_you, shown, cx), NavMenu::Factory, "Factory", inputs, cx)
                .into_any_element()
        });
        let add = icon_button("nav-add-project", icons::PLUS, IconSize::Standard, "Add project", cx)
            .nav_tooltip("Add project")
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                cx.emit(NavEvent::AddProject);
            }));
        let pressed = |screen| IconState::Toggle(inputs.screen == Some(screen));
        let new = icon_button_as("nav-new-thread", icons::PEN_LINE, IconSize::Standard, "New thread", pressed(NavScreen::Draft), cx)
            .nav_action_tooltip("New thread", "cockpit::NewThread")
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                cx.emit(NavEvent::NewThread);
            }));
        chrome::search_row(
            field,
            factory
                .into_iter()
                .chain([filter.into_any_element(), add.into_any_element(), new.into_any_element()])
                .collect(),
        )
    }

    /// The results in the list's place: a row per match, the highlighted
    /// one lit, or `No threads found`.
    pub(super) fn search_results(
        &self,
        state: &crate::NavState,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let matches = self.search_matches(state, cx);
        let wall = ferrite_core::clock::system_time();
        let cursor = self.search_cursor(&matches);
        let rows: Vec<AnyElement> = matches
            .iter()
            .enumerate()
            .map(|(at, row)| {
                let thread = row.key;
                let age = row
                    .activity_at
                    .map(|at| crate::row_age(at, wall))
                    .unwrap_or_default();
                let lit = cursor == Some(at);
                crate::row::result_row(row, age, lit)
                    .children(lit.then(|| self.search_reveal()))
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.emit(NavEvent::OpenResult(thread));
                    }))
                    .into_any_element()
            })
            .collect();
        let body = if rows.is_empty() {
            crate::list::empty("nav-no-results", "No threads found")
                .into_any_element()
        } else {
            chrome::results(rows).into_any_element()
        };
        crate::list_scroll(&self.scroll).child(body)
    }

    /// ↑ / ↓ in the field: the highlight moves, stopping at the ends.
    pub fn step_search(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(inputs) = self.inputs().cloned() else {
            return;
        };
        let matches = self.search_matches(&inputs.state, cx);
        let Some(at) = self.search_cursor(&matches) else {
            return;
        };
        let to = at.saturating_add_signed(by).min(matches.len() - 1);
        self.search_pick.set(Some(matches[to].key));
        self.reveal.set(true);
        cx.notify();
    }

    /// ⏎ in the field: the highlighted result opens.
    pub fn open_search_cursor(&mut self, cx: &mut Context<Self>) {
        let Some(inputs) = self.inputs().cloned() else {
            return;
        };
        let matches = self.search_matches(&inputs.state, cx);
        if let Some(at) = self.search_cursor(&matches) {
            cx.emit(NavEvent::OpenResult(matches[at].key));
        }
    }

    /// Esc in the field, or its clear button: the field empties and the
    /// list comes back.
    pub fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search.update(cx, |line, cx| line.set(String::new(), cx));
        self.search_pick.set(None);
        cx.notify();
    }

    /// Whether the search field has the keyboard.
    pub fn search_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.search.focus_handle(cx).is_focused(window)
    }

    // ------------------------------------------------------------ the foot

    /// The undo bar over the foot while the last Park or Snooze can be
    /// taken back: what was done, and `Undo` with its chord.
    pub(super) fn undo_bar(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let undo = self.undo.as_ref()?;
        let now = cx.background_executor().now();
        let opacity = undo.opacity(now);
        if opacity < 1.0 {
            ferrite_ui::motion::request_frame(window);
        }
        let chord = ferrite_ui::components::bound_chord_in("nav::Undo", Some("NavTree"))
            .map(|keys| ferrite_ui::components::chord_text(&keys).to_uppercase().into());
        let button = chrome::undo_button(chord, cx).on_click(cx.listener(|nav, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            nav.undo_nav(cx);
        }));
        Some(chrome::undo_bar(undo.words(), button, opacity))
    }

    /// The foot: Settings, Pull requests (the shown Thread's PR in the
    /// Panel, else the destination), Usage (the shown Provider's plan),
    /// free disk and the update door.
    pub(super) fn foot(&self, inputs: &NavInputs, cx: &mut Context<Self>) -> Div {
        let pressed = |screen| IconState::Toggle(inputs.screen == Some(screen));
        let settings = icon_button_as("nav-settings", icons::SLIDERS, IconSize::Standard, "Settings", pressed(NavScreen::Settings), cx)
            .nav_action_tooltip("Settings", "cockpit::OpenSettings")
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                cx.emit(NavEvent::Settings);
            }));
        let pulls = icon_button_as(
            "nav-pull-requests",
            icons::GIT_PULL_REQUEST,
            IconSize::Standard,
            "Pull requests",
            pressed(NavScreen::PullRequests),
            cx,
        )
            .nav_tooltip("Pull requests")
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                cx.emit(NavEvent::PullRequests);
            }));
        let usage = ferrite_pane::pane::plan_usage_popover(
            "nav-usage",
            // The popover opens it from the pointer only, so Tab passes it.
            icon_frame(
                "nav-usage",
                IconSize::Standard,
                "Usage",
                IconState::Plain,
                cx,
                |ink| {
                    icons::icon(icons::CHART_NO_AXES_COLUMN, ICON, TEXT)
                        .text_color(ink)
                        .into_any_element()
                },
            )
            .tab_stop(false)
            .nav_tooltip("Usage"),
            inputs.limits.clone(),
        );
        let mut end = Vec::new();
        if let Some((words, ink)) = inputs.free_disk.and_then(ferrite_ui::frame::free_disk_words) {
            end.push(chrome::free_disk(words, ink).into_any_element());
        }
        if let Some(tip) = inputs.update.clone() {
            end.push(update_door(tip, cx));
        }
        chrome::foot(
            vec![
                settings.into_any_element(),
                pulls.into_any_element(),
                usage.into_any_element(),
            ],
            end,
        )
    }

    /// Stand the undo bar for `act`, fading out after
    /// `NAV_UNDO_SHOWN_MS`.
    pub fn offer_undo(&mut self, act: UndoAct, cx: &mut Context<Self>) {
        let at = cx.background_executor().now();
        let undo = NavUndo { act, at };
        self.undo = Some(undo.clone());
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(NAV_UNDO_SHOWN_MS))
                .await;
            this.update(cx, |nav, cx| {
                if nav.undo.as_ref() == Some(&undo) {
                    nav.undo = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// ⌘Z while the list holds the keys, or the bar's Undo: the last Park
    /// revives, the last Snooze wakes, and the bar goes.
    pub(super) fn undo_nav(&mut self, cx: &mut Context<Self>) {
        let Some(undo) = self.undo.take() else {
            return;
        };
        cx.emit(NavEvent::Undo(undo.act));
        cx.notify();
    }
}

/// The update door, at the foot's right while a release is downloaded or
/// waiting: its press restarts onto it, as Settings' button does.
fn update_door(tip: SharedString, cx: &mut Context<NavView>) -> AnyElement {
    icon_button("nav-update", icons::ARROW_UP, IconSize::Standard, tip.clone(), cx)
        .nav_tooltip(tip)
        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            cx.emit(NavEvent::Update);
        }))
        .into_any_element()
}

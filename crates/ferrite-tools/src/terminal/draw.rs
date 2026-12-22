//! How the Terminal is drawn: its row of controls, and under it the shown
//! tab's shells beside or under one another.

use ferrite_core::ThreadKey;
use ferrite_ui::components::{
    self, icon_button, icon_button_as, ButtonKind, IconSize, IconState, Tip as _,
};
use ferrite_ui::surface_head::{surface_head, SurfaceHead};
use ferrite_ui::{icons, keymap, theme};
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, Axis, ClickEvent, Context, Div, Window};

use super::{Shell, State, Tab, TerminalInputs, TerminalsEvent, TerminalsView, SPLIT_MOST};

impl TerminalsView {
    /// The shown tab: its controls, then its shells.
    fn pane(&self, inputs: TerminalInputs, cx: &mut Context<Self>) -> Div {
        let (thread, number) = (inputs.thread, inputs.number);
        let pane = div()
            .debug_selector(|| "terminal-pane".into())
            .key_context(keymap::TERMINAL_PANE)
            .flex()
            .flex_col()
            .size_full();
        let Some(tab) = self.tab(thread, number) else {
            return pane;
        };
        let shells = tab.shells.iter().enumerate().map(|(at, shell)| {
            let id = shell.id;
            div()
                .debug_selector(move || format!("terminal-shell-{at}"))
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .when(at > 0, |face| match tab.split {
                    Axis::Horizontal => face.border_l_1(),
                    Axis::Vertical => face.border_t_1(),
                })
                .border_color(theme::LINE)
                // Before the press lands, so that what it asks for is of
                // this shell.
                .capture_any_mouse_down(cx.listener(move |view, _, _, cx| view.show_shell(id, cx)))
                .child(self.shell_face(thread, shell, cx))
        });
        let split = div()
            .flex()
            .flex_1()
            .min_h_0()
            .when(tab.split == Axis::Vertical, |split| split.flex_col())
            .children(shells.collect::<Vec<_>>());
        pane.child(self.head(inputs, tab, cx)).child(split)
    }

    fn head(&self, inputs: TerminalInputs, tab: &Tab, cx: &Context<Self>) -> SurfaceHead {
        let TerminalInputs {
            thread,
            number,
            more,
            ..
        } = inputs;
        let shown = tab.shells[tab.shown].id;
        let room = tab.shells.len() < SPLIT_MOST;
        let runs = tab.view().is_some();
        let key = components::bound_chord_in("find::Open", Some(keymap::TERMINAL));
        let split = |id: &'static str, glyph, label: &'static str, axis| {
            let state = if room {
                IconState::Plain
            } else {
                IconState::Disabled(Some("Four at most".into()))
            };
            let button = icon_button_as(id, glyph, IconSize::Standard, label, state, cx);
            let button = if room { button.tip(label) } else { button };
            button.on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.emit(TerminalsEvent::Split {
                    thread,
                    number,
                    axis,
                })
            }))
        };
        let press_more = cx.listener(move |view, _: &(), _, cx| {
            view.read_selection(thread, number, cx);
            cx.emit(TerminalsEvent::MoreButton { thread })
        });
        surface_head("terminal-head")
            // First, so that nothing takes its place under the pointer as it
            // goes: a second press would split again.
            .when(tab.shells.len() > 1, |head| {
                head.action(
                    icon_button(
                        "terminal-close-split",
                        icons::CLOSE,
                        IconSize::Standard,
                        "Close split",
                        cx,
                    )
                    .tip("Close split")
                    .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                        // The second press of a double click would close
                        // the neighbour, which is shown by then.
                        if event.click_count() == 1 {
                            cx.emit(TerminalsEvent::Close {
                                thread,
                                number,
                                shell: shown,
                            })
                        }
                    })),
                )
            })
            .action(
                icon_button_as(
                    "terminal-find",
                    icons::SEARCH,
                    IconSize::Standard,
                    "Find",
                    IconState::live(runs),
                    cx,
                )
                .tip_with_key("Find", key)
                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    view.open_find(thread, number, window, cx)
                })),
            )
            .action(split(
                "terminal-split-right",
                icons::COLUMNS,
                "Split right",
                Axis::Horizontal,
            ))
            .action(split(
                "terminal-split-down",
                icons::ROWS_2,
                "Split down",
                Axis::Vertical,
            ))
            .action(
                icon_button(
                    "terminal-new",
                    icons::PLUS,
                    IconSize::Standard,
                    "New terminal",
                    cx,
                )
                .tip("New terminal")
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(TerminalsEvent::New { thread })
                })),
            )
            .action(more.button(
                icon_button(
                    "terminal-more",
                    icons::ELLIPSIS,
                    IconSize::Standard,
                    "More terminal actions",
                    cx,
                ),
                "More",
                move |window, cx| press_more(&(), window, cx),
            ))
    }

    /// One shell: its grid with the find bar over it, or why it has none.
    fn shell_face(&self, thread: ThreadKey, shell: &Shell, cx: &mut Context<Self>) -> AnyElement {
        use ferrite_pane::find::{Close, Next, Previous};
        let id = shell.id;
        match &shell.state {
            State::Failed(why) => Self::failure(why.clone(), thread, id, cx),
            State::Running { view, find } => div()
                .size_full()
                .child(view.clone())
                .children(find.as_ref().map(|find| {
                    find.bar_pressed(cx.listener(move |view, _, _, cx| view.show_shell(id, cx)), cx)
                }))
                .on_action(
                    cx.listener(move |view, _: &Next, _, cx| view.search(id, Some(true), cx)),
                )
                .on_action(
                    cx.listener(move |view, _: &Previous, _, cx| view.search(id, Some(false), cx)),
                )
                .on_action(
                    cx.listener(move |view, _: &Close, window, cx| view.close_find(id, window, cx)),
                )
                .into_any_element(),
        }
    }

    /// Why the shell never started, and a way to try again.
    fn failure(
        why: String,
        thread: ThreadKey,
        shell: super::ShellId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use theme::*;
        div()
            .debug_selector(|| "terminal-failed".into())
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(S4))
            .px(px(S6))
            .text_size(px(T_MD))
            .text_color(rgb(TEXT_2))
            .child(
                div()
                    .w_full()
                    .text_center()
                    .whitespace_normal()
                    .child("The terminal could not start"),
            )
            .child(div().w_full().text_center().whitespace_normal().child(why))
            .child(
                components::text_button(
                    "terminal-retry",
                    ButtonKind::Plain,
                    "Try again",
                    false,
                    cx,
                )
                .debug_selector(|| "terminal-retry".into())
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(TerminalsEvent::Retry { thread, shell })
                })),
            )
            .into_any_element()
    }
}

impl Render for TerminalsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(inputs) = self.inputs.read(&(), cx) else {
            return div().into_any_element();
        };
        self.tend_focus(&inputs, window, cx);
        self.pane(inputs, cx).into_any_element()
    }
}

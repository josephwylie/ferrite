//! Settings › Connections: this app and each environment as a setting
//! card (`set_card`), the `+ Add` button under them, and the form that
//! pairs a new environment, over its own veil.

use super::*;
use ferrite_ui::frame::settings::{
    ConnectionAction, ConnectionForm, ConnectionMode, ConnectionRow, ConnectionSuggestions,
    ConnectionSync, WindowAct,
};
use gpui::component::input::InputState;
use gpui::component::ElementExt;
use gpui::Entity;

/// A setting's name: 13/500 `TEXT`.
fn name(value: impl Into<SharedString>) -> Div {
    components::text_ui()
        .min_w_0()
        .truncate()
        .line_height(px(LH_MD))
        .font_weight(W_LABEL)
        .child(value.into())
}

/// A line of the form's own: 12px in `ink`.
fn note(value: impl Into<SharedString>, ink: u32) -> Div {
    components::text_ui()
        .min_w_0()
        .text_size(px(T_SM))
        .line_height(px(LH_SM))
        .text_color(rgb(ink))
        .child(value.into())
}

/// A dialog's title: 14/500 `TEXT`.
fn title_line(value: impl Into<SharedString>) -> Div {
    components::text_ui()
        .text_size(px(T_LG))
        .font_weight(W_LABEL)
        .child(value.into())
}

/// A text button that does `act`, named and selected by `id`; disabled
/// (`!enabled`) it takes no press.
fn button(
    id: impl Into<SharedString>,
    kind: components::ButtonKind,
    label: impl Into<SharedString>,
    enabled: bool,
    act: WindowAct,
    cx: &App,
) -> Button {
    let id = id.into();
    let label: SharedString = label.into();
    components::text_button(id.clone(), kind, label.clone(), !enabled, cx)
        .debug_selector(move || id.to_string())
        .accessibility_label(label)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            if enabled {
                act(window, cx);
            }
        })
}

/// A labelled field, the shared field's box (`HOVER` at `R_CTL`, `CTL`
/// high) around the kit's input.
fn field(
    id: &'static str,
    label: &'static str,
    input: &Entity<InputState>,
    disabled: bool,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(S3))
        .child(note(label, TEXT_2).font_weight(W_LABEL))
        .child(
            div().debug_selector(move || id.into()).child(
                Input::new(input)
                    .h(px(CTL))
                    .text_size(px(T_SM))
                    .rounded(px(R_CTL))
                    .bg(HOVER)
                    .border_color(TRANSPARENT)
                    .aria_label(label)
                    .disabled(disabled),
            ),
        )
}

/// How to reach the environment: a setting card that presses, its mark,
/// name and what it means; the chosen one `SEL` in a `LINE_2` hairline.
/// In a `compact` form it drops its meaning to a tooltip and hugs its
/// mark.
fn mode_card(
    mode: ConnectionMode,
    selected: bool,
    busy: bool,
    compact: bool,
    choose: Rc<dyn Fn(ConnectionMode, &mut Window, &mut App)>,
    cx: &App,
) -> Button {
    let (id, title, description, glyph) = match mode {
        ConnectionMode::Remote => (
            "connection-mode-remote",
            "Remote link",
            "Enter a backend host and pairing code.",
            icons::CODE,
        ),
        ConnectionMode::Ssh => (
            "connection-mode-ssh",
            "SSH",
            "Use local SSH config, agent, and tunnels for the backend.",
            icons::TERMINAL,
        ),
    };
    let rest: gpui::Hsla = if selected { SEL.into() } else { TRANSPARENT.into() };
    components::faded_button(id, rest, HOVER.into(), HOVER.into(), rgb(TEXT).into(), cx)
        .debug_selector(move || id.into())
        .accessibility_label(title)
        .selected(selected)
        .disabled(busy)
        .tab_stop(!busy)
        .flex_1()
        .min_w_0()
        .h(px(if compact { SETTINGS_ICON + 2.0 * S2 } else { SETTINGS_CARD_H }))
        .px(px(S5))
        .justify_start()
        .rounded(px(R_CARD))
        .shadow(components::inset_ring(if selected { LINE_2 } else { LINE }))
        .child(
            div()
                .id((id, 0usize))
                .flex()
                .items_center()
                .w_full()
                .gap(px(S5))
                .when(compact, |row| row.tooltip(ferrite_ui::menu::tooltip(description)))
                .child(set_icon(glyph, None))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(INSET_XS))
                        .child(name(title))
                        .when(!compact, |column| {
                            column.child(sub_line(description).whitespace_normal())
                        }),
                ),
        )
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            if !busy {
                choose(mode, window, cx);
            }
        })
}

fn show_suggestions(
    list: ConnectionSuggestions,
    choose: Rc<dyn Fn(SharedString, &mut Window, &mut App)>,
    anchor: gpui::Bounds<gpui::Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let below = (window.viewport_size().height - anchor.bottom() - px(S7)).max(px(0.));
    let above = (anchor.top() - px(S7)).max(px(0.));
    let upwards = below < px(3.0 * ROW) && above > below;
    let height = if upwards { above } else { below }.min(px(MENU_MAX_H));
    let highlighted = list.highlighted;
    let message_height = if list.message.is_some() {
        px(ROW)
    } else {
        px(0.)
    };
    let mut popup = components::floating_surface()
        .id("connection-host-suggestions")
        .debug_selector(|| "connection-host-suggestions".into())
        .w(anchor.size.width)
        .children(list.message.map(|message| {
            ferrite_ui::menu::note(message).text_size(px(T_SM)).truncate()
        }))
        .child(
            div()
                .id("connection-host-suggestions-scroll")
                .max_h((height - px(2.0 * S2) - message_height).max(px(ROW)))
                .overflow_y_scroll()
                .track_scroll(&list.scroll)
                .children(list.rows.into_iter().enumerate().map(|(at, host)| {
                    let choose = choose.clone();
                    div()
                        .id(("connection-host-suggestion", at))
                        .debug_selector(move || format!("connection-host-suggestion-{at}"))
                        .flex()
                        .items_center()
                        .gap(px(S4))
                        .h(px(ROW))
                        .px(px(MENU_ROW_PAD_X))
                        .rounded(px(R_CTL))
                        .cursor_pointer()
                        .text_color(rgb(TEXT_2))
                        .when(highlighted == Some(at), |row| row.bg(HOVER).text_color(rgb(TEXT)))
                        .hover(|row| row.bg(HOVER).text_color(rgb(TEXT)))
                        .child(div().flex_shrink_0().child(host.label))
                        .child(note(host.address, TEXT_3).flex_1().truncate())
                        .when(at < 9, |row| {
                            let keys = ferrite_ui::keymap::PLATFORM.chord(&(at + 1).to_string());
                            row.child(ferrite_ui::menu::key_label(&keys).flex_shrink_0())
                        })
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            choose(host.value.clone(), window, cx);
                        })
                })),
        )
        .into_any_element();
    let size = popup.layout_as_root(gpui::AvailableSpace::min_size(), window, cx);
    let top = if upwards {
        anchor.top() - px(S2) - size.height
    } else {
        anchor.bottom() + px(S2)
    };
    window.defer_draw(popup, gpui::point(anchor.left(), top), 5, None);
}

pub(super) fn form(form: ConnectionForm, window: &Window, cx: &App) -> AnyElement {
    let ConnectionForm::Editing {
        fields,
        mode,
        signing_in,
        focus,
        suggestions: list,
        choose_mode,
        open_suggestions,
        choose_host,
        progress,
        error,
        warning,
        verification,
        submit,
        cancel,
    } = form
    else {
        return div().into_any_element();
    };
    let busy = progress.is_some();
    let compact = window.viewport_size().height < px(600.);
    let (title, lead, verb, doing): (SharedString, SharedString, &str, &str) = match &signing_in {
        Some(name) => (
            format!("Sign in to {name}").into(),
            format!("Enter a new pairing code from {name}.").into(),
            "Sign in",
            "Signing in…",
        ),
        None => (
            "Add Environment".into(),
            "Pair another environment to this client.".into(),
            "Add environment",
            "Adding…",
        ),
    };
    let host = field("connection-host", "SSH host or alias", &fields.host, busy)
        .relative()
        .capture_any_mouse_down(move |event, window, cx| {
            if event.button == MouseButton::Left {
                open_suggestions(window, cx);
            }
        })
        .when_some(list, |host, list| {
            host.on_prepaint(move |bounds, window, cx| {
                show_suggestions(list, choose_host, bounds, window, cx);
            })
        });
    let pair = |wide: Div, narrow: Div, narrow_w: f32| {
        div()
            .flex()
            .gap(px(S5))
            .child(wide)
            .child(div().w(px(narrow_w)).flex_shrink_0().child(narrow))
    };
    let fields = match mode {
        ConnectionMode::Remote => div()
            .flex()
            .flex_col()
            .gap(px(S5))
            .child(pair(
                field("connection-remote-host", "Host", &fields.remote_host, busy),
                field("connection-pairing-code", "Pairing code", &fields.pairing_code, busy),
                10.0 * S6,
            ))
            .child(sub_line(
                "Paste a full pairing URL here to fill both fields automatically.",
            )),
        ConnectionMode::Ssh => div()
            .flex()
            .flex_col()
            .gap(px(if compact { S4 } else { S5 }))
            .child(host)
            .child(pair(
                field("connection-username", "Username", &fields.username, busy),
                field("connection-port", "Port", &fields.port, busy),
                7.0 * S6,
            )),
    };
    let submit_button = || {
        let kind = components::ButtonKind::Primary;
        let words = if busy { doing } else { verb };
        let label = if signing_in.is_none() {
            components::led(icons::PLUS, words, kind.ink()).into_any_element()
        } else {
            div().child(words).into_any_element()
        };
        let submit = submit.clone();
        components::text_button("connection-submit", kind, label, busy, cx)
            .debug_selector(|| "connection-submit".into())
            .accessibility_label(verb)
            .w_full()
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                if !busy {
                    submit(window, cx);
                }
            })
    };
    let close = cancel.clone();
    let card = div()
        .id("connection-dialog")
        .debug_selector(|| "connection-dialog".into())
        .relative()
        .flex()
        .flex_col()
        .w(px(768.))
        .max_w_full()
        .max_h(gpui::relative(if compact { 0.94 } else { 0.8 }))
        .rounded(px(R_PANE))
        .bg(rgb(SURFACE))
        .shadow(components::lift())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .px(px(S7))
                .pt(px(S7))
                .pb(px(S4))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(S2))
                .child(title_line(title.clone()))
                .when(!compact, |header| header.child(sub_line(lead))),
        )
        .child(
            div().absolute().top(px(S4)).right(px(S4)).child(
                components::icon_button(
                    "connection-close",
                    icons::CLOSE,
                    components::IconSize::Standard,
                    format!("Close {title}"),
                    cx,
                )
                .debug_selector(|| "connection-close".into())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    close(window, cx);
                }),
            ),
        )
        .child(
            div()
                .id("connection-dialog-body")
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .min_h_0()
                .px(px(S7))
                .pt(px(S2))
                .pb(px(if compact { 0. } else { S7 }))
                .gap(px(if compact { S4 } else { S6 }))
                // A link signing back in stays the link it is.
                .when(signing_in.is_none(), |body| {
                    body.child(
                        div()
                            .flex()
                            .gap(px(S4))
                            .child(mode_card(
                                ConnectionMode::Remote,
                                mode == ConnectionMode::Remote,
                                busy,
                                compact,
                                choose_mode.clone(),
                                cx,
                            ))
                            .child(mode_card(
                                ConnectionMode::Ssh,
                                mode == ConnectionMode::Ssh,
                                busy,
                                compact,
                                choose_mode,
                                cx,
                            )),
                    )
                })
                .child(fields)
                .children(error.map(|error| {
                    note(error, DANGER)
                        .debug_selector(|| "connection-error".into())
                        .when(mode == ConnectionMode::Ssh, |error| {
                            error
                                .p(px(S5))
                                .rounded(px(R_CARD))
                                .bg(FAIL_STRIP)
                                .shadow(components::inset_ring(FAIL_STRIP_RING))
                        })
                }))
                .children(warning.map(|warning| {
                    note(warning, TEXT_2).debug_selector(|| "connection-warning".into())
                }))
                .children(progress.map(|progress| {
                    note(progress, TEXT_2).debug_selector(|| "connection-progress".into())
                }))
                .when(!compact, |body| body.child(submit_button())),
        )
        .when(compact, |card| {
            card.child(
                div()
                    .flex_shrink_0()
                    .px(px(S6))
                    .pt(px(S4))
                    .pb(px(S5))
                    .child(submit_button()),
            )
        });
    let backdrop_cancel = cancel.clone();
    let mut overlay = div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p(px(S6))
        .id("connection-backdrop")
        .debug_selector(|| "connection-backdrop".into())
        .track_focus(&focus)
        .tab_group()
        .bg(VEIL)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            backdrop_cancel(window, cx);
        })
        .child(card);
    if let Some(verification) = verification {
        let submit = verification.submit.clone();
        let confirm = verification.response.is_none();
        let dialog = div()
            .id("connection-verification")
            .debug_selector(|| "connection-verification".into())
            .when_some(verification.focus.as_ref(), |dialog, focus| {
                dialog.track_focus(focus)
            })
            .on_key_down(move |event, window, cx| {
                if confirm
                    && event.keystroke.key == "enter"
                    && !event.keystroke.modifiers.modified()
                {
                    cx.stop_propagation();
                    submit(window, cx);
                }
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(448.))
            .max_w_full()
            .p(px(S7))
            .rounded(px(R_PANE))
            .bg(rgb(SURFACE))
            .shadow(components::lift())
            .flex()
            .flex_col()
            .gap(px(S6))
            .child(title_line("SSH verification required"))
            .child(sub_line(verification.target))
            .child(
                div()
                    .id("connection-prompt-scroll")
                    .debug_selector(|| "connection-prompt".into())
                    .max_h(px(4.0 * LH_LG))
                    .overflow_y_scroll()
                    .child(components::text_ui().child(verification.prompt)),
            )
            .children(verification.response.map(|response| {
                field("connection-response", "Password or passphrase", &response, false)
            }))
            .child(sub_line(verification.expires))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(S4))
                    .child(button(
                        "connection-cancel",
                        components::ButtonKind::Plain,
                        "Cancel",
                        true,
                        cancel,
                        cx,
                    ))
                    .child(button(
                        "connection-verify-submit",
                        components::ButtonKind::Primary,
                        "Continue",
                        true,
                        verification.submit,
                        cx,
                    )),
            );
        overlay = overlay.child(
            div()
                .absolute()
                .inset_0()
                .p(px(S6))
                .flex()
                .items_center()
                .justify_center()
                .bg(VEIL)
                .child(dialog),
        );
    }
    overlay.into_any_element()
}

/// The environments' group under its heading: a card for each, or one
/// that says there are none; then `+ Add`, and what the list says of
/// itself.
pub(super) fn group(group: &Group, cx: &App) -> Div {
    let form = group.rows.iter().find_map(|row| match &row.control {
        Control::ConnectionForm(form) => Some(form),
        _ => None,
    });
    let rows: Vec<_> = group
        .rows
        .iter()
        .filter_map(|row| match &row.control {
            Control::ConnectionRow(row) => Some(row.clone()),
            _ => None,
        })
        .collect();
    let empty = rows.is_empty() && form.is_some();
    let add = form.map(|form| {
        let (open, live): (WindowAct, bool) = match form {
            ConnectionForm::Closed { open, .. } => (open.clone(), true),
            _ => (Rc::new(|_: &mut Window, _: &mut App| {}), false),
        };
        let kind = components::ButtonKind::Plain;
        div().flex().child(
            components::text_button(
                "connection-add",
                kind,
                components::led(icons::PLUS, "Add", kind.ink()),
                !live,
                cx,
            )
            .debug_selector(|| "connection-add".into())
            .accessibility_label("Add")
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                open(window, cx);
            }),
        )
    });
    div()
        .flex()
        .flex_col()
        .gap(px(S4))
        .when(empty, |list| {
            list.child(
                set_card()
                    .debug_selector(|| "connections-empty".into())
                    .child(set_icon(icons::GLOBE, None))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(INSET_XS))
                            .min_w_0()
                            .child(name("No saved remote environments"))
                            .child(sub_line(
                                "Pair a remote backend to make it available in this client.",
                            )),
                    ),
            )
        })
        .children(rows.into_iter().map(|connection| row(connection, cx)))
        .children(add)
        .children(group.note.clone().map(sub_line))
        .children(
            form.and_then(|form| match form {
                ConnectionForm::Closed { error, .. } => error.clone(),
                _ => None,
            })
            .map(|error| note(error, DANGER).debug_selector(|| "connection-error".into())),
        )
}

/// A toggle on an environment's card (`components::toggle_button`): a
/// stop that flips on a press, Enter or Space.
fn switch(toggle: ConnectionAction, on: bool, label: String, cx: &App) -> Div {
    let id = toggle.id.clone();
    div().debug_selector(move || id.to_string()).child(
        components::toggle_button(toggle.id.clone(), on, label, cx)
            .disabled(!toggle.enabled)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                (toggle.act)(window, cx)
            }),
    )
}

/// A remote environment's "Sync my setup", at its card's right: its
/// actions, its name and its toggle.
fn sync_controls(sync: ConnectionSync, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(S5))
        .children(sync.actions.into_iter().map(|action| {
            button(
                action.id.clone(),
                components::ButtonKind::Plain,
                action.label,
                action.enabled,
                action.act,
                cx,
            )
        }))
        // A sign-in is each computer's own (ADR 0050).
        .child(
            div()
                .id(SharedString::from(format!("{}-label", sync.toggle.id)))
                .flex_shrink_0()
                .tooltip(ferrite_ui::menu::tooltip(
                    "Skills, plugins and settings sync. Each computer keeps its own sign-in.",
                ))
                .child(note("Sync my setup", TEXT_3)),
        )
        .child(switch(sync.toggle, sync.on, "Sync my setup".into(), cx))
}

/// An environment's card: its mark with its state's dot, its name over
/// how it is reached and where it and its sync stand, then its sync, its
/// toggle and its menu; under them, its projects folder while it is being
/// changed and the removal while it is being confirmed.
pub(super) fn row(row: ConnectionRow, cx: &App) -> Div {
    let enabled = row.enabled;
    // Only the Local environment has no target: it is this computer.
    let here = row.target.is_empty();
    let toggle = row
        .actions
        .iter()
        .find(|action| action.id.starts_with("connection-toggle-"))
        .cloned();
    let menu_actions: Vec<_> = row
        .actions
        .iter()
        .filter(|action| !action.id.starts_with("connection-toggle-"))
        .cloned()
        .collect();
    let menu_id: SharedString = row
        .actions
        .first()
        .and_then(|action| action.id.rsplit('-').next())
        .map(|index| format!("connection-menu-{index}"))
        .unwrap_or_else(|| "connection-menu-local".into())
        .into();
    let mut actions = div().flex().items_center().flex_shrink_0().gap(px(S5));
    let sync_status = row.sync.as_ref().map(|sync| {
        let selector = format!("{}-status", sync.toggle.id);
        note(sync.status.clone(), if sync.failed { DANGER } else { TEXT_3 })
            .flex_shrink_0()
            .debug_selector(move || selector.clone())
    });
    if let Some(sync) = row.sync {
        actions = actions.child(sync_controls(sync, cx));
    }
    if let Some(toggle) = toggle {
        actions = actions.child(switch(toggle, enabled, format!("Enable {}", row.name), cx));
    }
    if !menu_actions.is_empty() {
        let selector = menu_id.clone();
        actions = actions.child(
            components::icon_button(
                menu_id,
                icons::ELLIPSIS,
                components::IconSize::Standard,
                "Environment actions",
                cx,
            )
            .debug_selector(move || selector.to_string())
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
                menu_actions
                    .iter()
                    .fold(menu.min_w(px(MENU_W)), |menu, action| {
                        let action = action.clone();
                        let id = action.id.clone();
                        let item = MenuItem::new(action.label.clone()).disabled(!action.enabled);
                        menu.item(
                            PopupMenuItem::element(move |_, _| {
                                components::kit_row(ferrite_ui::menu::row_face(&item, false, false))
                                    .debug_selector({
                                        let id = id.clone();
                                        move || id.to_string()
                                    })
                            })
                            .disabled(!action.enabled)
                            .on_click(move |_, window, cx| (action.act)(window, cx)),
                        )
                    })
            }),
        );
    }
    let reach = if here {
        row.status.to_string()
    } else {
        format!("{} · {}", row.target, row.status)
    };
    let dot = if row.connected {
        OK
    } else if enabled {
        DANGER
    } else {
        TEXT_3
    };
    let line = div()
        .flex()
        .items_center()
        .w_full()
        .gap(px(S5))
        .child(set_icon(icons::machine(here), Some(dot)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(INSET_XS))
                .min_w_0()
                .flex_1()
                .when(!enabled && !here, |identity| identity.opacity(0.5))
                .child(name(row.name))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .gap(px(CH))
                        .child(sub_line(reach).truncate())
                        .children(sync_status.map(|status| {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(CH))
                                .min_w_0()
                                .child(sub_line("\u{b7}"))
                                .child(status.truncate())
                        })),
                )
                .children(row.detail.map(sub_line)),
        )
        .child(actions);
    set_card()
        .flex_col()
        .justify_center()
        .child(line)
        .children(row.projects.map(|projects| {
            div()
                .flex()
                .items_end()
                .w_full()
                .gap(px(S4))
                .pl(px(SETTINGS_ICON + S5))
                .child(field(
                    "connection-projects-dir",
                    "Projects folder",
                    &projects.input,
                    false,
                ))
                .child(button(
                    "connection-projects-cancel",
                    components::ButtonKind::Plain,
                    "Cancel",
                    true,
                    projects.cancel,
                    cx,
                ))
                .child(button(
                    "connection-projects-save",
                    components::ButtonKind::Primary,
                    "Save",
                    true,
                    projects.save,
                    cx,
                ))
        }))
        .children(row.removal.map(|(confirm, cancel)| {
            div()
                .flex()
                .items_center()
                .w_full()
                .gap(px(S4))
                .pl(px(SETTINGS_ICON + S5))
                .child(
                    sub_line("Remove this environment? Remote agents will keep running.")
                        .flex_1(),
                )
                .child(button(
                    "connection-remove-cancel",
                    components::ButtonKind::Plain,
                    "Cancel",
                    true,
                    cancel,
                    cx,
                ))
                .child(button(
                    "connection-remove-confirm",
                    components::ButtonKind::Danger,
                    "Remove environment",
                    true,
                    confirm,
                    cx,
                ))
        }))
}

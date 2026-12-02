use ferrite_ui::theme::{
    ACCENT, FLOAT, HOVER, LINE, LINE_2, R_CAP, R_CARD, R_CTL, R_PANE, SEL, SUNKEN, TEXT, TEXT_2, VEIL,
};
use super::*;
use ferrite_ui::frame::settings::{
    ConnectionAction, ConnectionForm, ConnectionMode, ConnectionRow, ConnectionSuggestions,
    ConnectionSync, WindowAct,
};
use gpui::component::ElementExt;

fn text(value: impl Into<SharedString>, size: f32, color: u32) -> Div {
    div()
        .min_w_0()
        .text_size(px(size))
        .line_height(px(size * 1.5))
        .text_color(rgb(color))
        .child(value.into())
}

fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    enabled: bool,
    act: WindowAct,
    cx: &App,
) -> Button {
    let id = id.into();
    let label: SharedString = label.into();
    components::faded_button(
        id.clone(),
        rgb(FLOAT).into(),
        HOVER.into(),
        SEL.into(),
        rgb(TEXT).into(),
        cx,
    )
    .debug_selector(move || id.to_string())
    .accessibility_label(label)
    .disabled(!enabled)
    .tab_stop(enabled)
    .h(px(32.))
    .px(px(12.))
    .rounded(px(R_CARD))
    .border_1()
    .border_color(LINE)
    .when(!enabled, |button| button.opacity(0.5).cursor_default())
    .on_click(move |_, window, cx| {
        cx.stop_propagation();
        if enabled {
            act(window, cx);
        }
    })
}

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
        .gap(px(6.))
        .child(text(label, 12., TEXT).font_weight(gpui::FontWeight::MEDIUM))
        .child(
            div().debug_selector(move || id.into()).child(
                Input::new(input)
                    .h(px(32.))
                    .text_size(px(14.))
                    .rounded(px(R_CARD))
                    .bg(rgb(SUNKEN))
                    .border_color(LINE)
                    .aria_label(label)
                    .disabled(disabled),
            ),
        )
}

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
    components::faded_button(
        id,
        if selected {
            SEL.into()
        } else {
            rgb(FLOAT).into()
        },
        HOVER.into(),
        SEL.into(),
        rgb(TEXT).into(),
        cx,
    )
    .debug_selector(move || id.into())
    .accessibility_label(title)
    .selected(selected)
    .disabled(busy)
    .tab_stop(!busy)
    .flex_1()
    .min_w_0()
    .h(px(if compact { 44. } else { 96. }))
    .p(px(if compact { 8. } else { 16. }))
    .items_start()
    .justify_start()
    .rounded(px(R_CARD))
    .border_1()
    .border_color(if selected { LINE_2 } else { LINE })
    .child(
        div()
            .id((id, 0usize))
            .flex()
            .items_start()
            .when(compact, |row| row.items_center())
            .when(compact, |row| row.tooltip(ferrite_ui::menu::tooltip(description)))
            .w_full()
            .h_full()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .size(px(if compact { 24. } else { 32. }))
                    .mt(px(if compact { 0. } else { 2. }))
                    .rounded(px(R_CTL))
                    .border_1()
                    .border_color(if selected { LINE_2 } else { LINE })
                    .child(icon(glyph, 16., if selected { ACCENT } else { TEXT_2 })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(4.))
                    .child(text(title, 14., TEXT).font_weight(gpui::FontWeight::MEDIUM))
                    .when(!compact, |column| {
                        column.child(text(description, 12., TEXT_2).whitespace_normal())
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
    let below = (window.viewport_size().height - anchor.bottom() - px(20.)).max(px(0.));
    let above = (anchor.top() - px(20.)).max(px(0.));
    let upwards = below < px(96.) && above > below;
    let height = if upwards { above } else { below }.min(px(296.));
    let highlighted = list.highlighted;
    let message_height = if list.message.is_some() {
        px(32.)
    } else {
        px(0.)
    };
    let mut popup = div()
        .id("connection-host-suggestions")
        .debug_selector(|| "connection-host-suggestions".into())
        .flex()
        .flex_col()
        .w(anchor.size.width)
        .rounded(px(R_CARD))
        .bg(rgb(FLOAT))
        .border_1()
        .border_color(LINE)
        .shadow(components::float_shadow())
        .p(px(4.))
        .children(list.message.map(|message| {
            text(message, 12., TEXT_2)
                .h(px(32.))
                .px(px(8.))
                .py(px(6.))
                .truncate()
        }))
        .child(
            div()
                .id("connection-host-suggestions-scroll")
                .max_h((height - px(8.) - message_height).max(px(32.)))
                .overflow_y_scroll()
                .track_scroll(&list.scroll)
                .children(list.rows.into_iter().enumerate().map(|(at, host)| {
                    let choose = choose.clone();
                    div()
                        .id(("connection-host-suggestion", at))
                        .debug_selector(move || format!("connection-host-suggestion-{at}"))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .h(px(32.))
                        .px(px(8.))
                        .rounded(px(R_CAP))
                        .cursor_pointer()
                        .when(highlighted == Some(at), |row| row.bg(HOVER))
                        .hover(|row| row.bg(HOVER))
                        .child(
                            text(host.label, 14., TEXT)
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .truncate(),
                        )
                        .child(text(host.address, 12., TEXT_2).flex_1().truncate())
                        .when(at < 9, |row| {
                            let keys = ferrite_ui::keymap::PLATFORM.chord(&(at + 1).to_string());
                            row.child(text(components::chord_text(&keys), 12., TEXT_2))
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
        anchor.top() - px(4.) - size.height
    } else {
        anchor.bottom() + px(4.)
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
    let host = field(
        "connection-host",
        "SSH host or alias",
        &fields.host,
        busy
    )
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
    let fields = match mode {
        ConnectionMode::Remote => div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(field(
                        "connection-remote-host",
                        "Host",
                        &fields.remote_host,
                        busy
                    ))
                    .child(div().w(px(160.)).flex_shrink_0().child(field(
                        "connection-pairing-code",
                        "Pairing code",
                        &fields.pairing_code,
                        busy
                    ))),
            )
            .child(text(
                "Paste a full pairing URL here to fill both fields automatically.",
                12.,
                TEXT_2,
            )),
        ConnectionMode::Ssh => div()
            .flex()
            .flex_col()
            .gap(px(if compact { 8. } else { 12. }))
            .child(host)
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(field(
                        "connection-username",
                        "Username",
                        &fields.username,
                        busy
                    ))
                    .child(div().w(px(112.)).flex_shrink_0().child(field(
                        "connection-port",
                        "Port",
                        &fields.port,
                        busy
                    ))),
            ),
    };
    let submit_button = || {
        button("connection-submit", verb, !busy, submit.clone(), cx)
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .when(signing_in.is_none(), |row| {
                        row.child(icon(icons::PLUS, 14., TEXT_2))
                    })
                    .child(text(if busy { doing } else { verb }, 14., TEXT)),
            )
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
        .bg(rgb(FLOAT))
        .border_1()
        .border_color(LINE)
        .shadow(components::float_shadow())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .px(px(if compact { 16. } else { 24. }))
                .pt(px(if compact { 12. } else { 24. }))
                .pb(px(if compact { 8. } else { 12. }))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    text(title.clone(), if compact { 18. } else { 20. }, TEXT)
                        .font_weight(gpui::FontWeight::SEMIBOLD),
                )
                .when(!compact, |header| header.child(text(lead, 14., TEXT_2))),
        )
        .child(
            div().absolute().top(px(8.)).right(px(8.)).child(
                button("connection-close", format!("Close {title}"), true, close, cx)
                    .size(px(32.))
                    .p_0()
                    .border_0()
                    .child(icon(icons::CLOSE, 16., TEXT_2)),
            ),
        )
        .child(
            div()
                .id("connection-dialog-body")
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .min_h_0()
                .px(px(if compact { 16. } else { 24. }))
                .pt(px(4.))
                .pb(px(if compact { 0. } else { 24. }))
                .gap(px(if compact { 10. } else { 16. }))
                // A link signing back in stays the link it is.
                .when(signing_in.is_none(), |body| {
                    body.child(
                        div()
                            .flex()
                            .gap(px(12.))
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
                    text(error, 12., DANGER)
                        .debug_selector(|| "connection-error".into())
                        .when(mode == ConnectionMode::Ssh, |error| {
                            error
                                .p(px(12.))
                                .rounded(px(R_CARD))
                                .border_1()
                                .border_color(rgb(DANGER))
                        })
                }))
                .children(warning.map(|warning| {
                    text(warning, 12., TEXT_2).debug_selector(|| "connection-warning".into())
                }))
                .children(progress.map(|progress| {
                    text(progress, 12., TEXT_2).debug_selector(|| "connection-progress".into())
                }))
                .when(!compact, |body| body.child(submit_button())),
        )
        .when(compact, |card| {
            card.child(
                div()
                    .flex_shrink_0()
                    .px(px(16.))
                    .pt(px(8.))
                    .pb(px(12.))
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
        .p(px(16.))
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
            .p(px(24.))
            .rounded(px(R_PANE))
            .bg(rgb(FLOAT))
            .border_1()
            .border_color(LINE)
            .shadow(components::float_shadow())
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                text("SSH verification required", 20., TEXT)
                    .font_weight(gpui::FontWeight::SEMIBOLD),
            )
            .child(text(verification.target, 14., TEXT_2))
            .child(
                div()
                    .id("connection-prompt-scroll")
                    .debug_selector(|| "connection-prompt".into())
                    .max_h(px(96.))
                    .overflow_y_scroll()
                    .child(text(verification.prompt, 14., TEXT)),
            )
            .children(verification.response.map(|response| {
                field(
                    "connection-response",
                    "Password or passphrase",
                    &response,
                    false
                )
            }))
            .child(text(verification.expires, 12., TEXT_2))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button("connection-cancel", "Cancel", true, cancel, cx).child(text(
                            "Cancel",
                            14.,
                            TEXT,
                        )),
                    )
                    .child(
                        button(
                            "connection-verify-submit",
                            "Continue",
                            true,
                            verification.submit,
                            cx,
                        )
                        .child(text("Continue", 14., TEXT)),
                    ),
            );
        overlay = overlay.child(
            div()
                .absolute()
                .inset_0()
                .p(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .bg(VEIL)
                .child(dialog),
        );
    }
    overlay.into_any_element()
}

pub(super) fn group(label: Option<SharedString>, group: &Group, cx: &App) -> Div {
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
    let remote = form.is_some();
    let mut header = div()
        .flex()
        .items_center()
        .justify_between()
        .min_h(px(28.))
        .px(px(16.))
        .child(
            text(label.unwrap_or_default(), 16., TEXT).font_weight(gpui::FontWeight::SEMIBOLD),
        );
    if let Some(ConnectionForm::Closed { open, .. }) = form {
        header = header.child(
            button("connection-add", "Add", true, open.clone(), cx)
                .h(px(24.))
                .border_0()
                .px(px(4.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(icon(icons::PLUS, 12., TEXT_2))
                        .child(text("Add", 12., TEXT_2)),
                ),
        );
    } else if form.is_some() {
        header = header.child(text("+ Add", 12., TEXT_2));
    }
    let empty = rows.is_empty();
    let content = div()
        .flex()
        .flex_col()
        .rounded(px(R_PANE))
        .border_1()
        .border_color(LINE)
        .bg(rgb(FLOAT))
        .when(remote && empty, |body| {
            body.child(
                div()
                    .debug_selector(|| "connections-empty".into())
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .min_h(px(208.))
                    .px(px(16.))
                    .gap(px(8.))
                    .child(icon(icons::GLOBE, 24., TEXT_2))
                    .child(
                        text("No saved remote environments", 14., TEXT)
                            .font_weight(gpui::FontWeight::MEDIUM),
                    )
                    .child(text(
                        "Pair a remote backend to make it available in this client.",
                        12.,
                        TEXT_2,
                    )),
            )
        })
        .children(rows.into_iter().enumerate().map(|(at, connection)| {
            row(connection, cx).when(at > 0, |row| row.border_t_1().border_color(LINE))
        }));
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(header)
        .child(content)
        .children(group.note.clone().map(|note| text(note, 12., TEXT_2)))
        .children(
            form.and_then(|form| match form {
                ConnectionForm::Closed { error, .. } => error.clone(),
                _ => None,
            })
            .map(|error| text(error, 12., DANGER).debug_selector(|| "connection-error".into())),
        )
}

/// Every Settings toggle's face (`Control::Toggle`): a stop that flips on
/// a press, Enter or Space.
fn switch(toggle: ConnectionAction, on: bool, label: String, cx: &App) -> Div {
    let id = toggle.id.clone();
    let none: gpui::Hsla = TRANSPARENT.into();
    div().debug_selector(move || id.to_string()).child(
        components::faded_button(toggle.id.clone(), none, none, none, rgb(TEXT).into(), cx)
            .tab_stop(true)
            .selected(on)
            .disabled(!toggle.enabled)
            .accessibility_label(label)
            .h(px(SETTINGS_CONTROL_H))
            .px(px(S2))
            .child(components::switch(
                SharedString::from(format!("{}-switch", toggle.id)),
                on,
            ))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                (toggle.act)(window, cx)
            }),
    )
}

/// A remote environment's "Sync my setup": its switch, under the
/// environment's own and past the room of its menu (`menu`), and where its
/// last sync stands, under the environment's name.
fn sync_line(sync: ConnectionSync, menu: bool, cx: &App) -> Div {
    let selector = format!("{}-status", sync.toggle.id);
    div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(px(8.))
        .pl(px(28.))
        // A sign-in is each computer's own (ADR 0050).
        .child(
            div()
                .id(SharedString::from(format!("{}-label", sync.toggle.id)))
                .flex_shrink_0()
                .tooltip(ferrite_ui::menu::tooltip(
                    "Skills, plugins and settings sync. Each computer keeps its own sign-in.",
                ))
                .child(text("Sync my setup", 12., TEXT)),
        )
        .child(
            text(sync.status, 12., if sync.failed { DANGER } else { TEXT_2 })
                .flex_1()
                .truncate()
                .debug_selector(move || selector.clone()),
        )
        .children(sync.actions.into_iter().map(|action| {
            button(action.id.clone(), action.label.clone(), action.enabled, action.act.clone(), cx)
                .h(px(24.))
                .px(px(8.))
                .flex_shrink_0()
                .child(text(action.label, 12., TEXT))
        }))
        .child(switch(sync.toggle, sync.on, "Sync my setup".into(), cx))
        .when(menu, |line| line.child(div().w(px(MENU_W)).flex_shrink_0()))
}

/// The side of a row's square menu button.
const MENU_W: f32 = 28.;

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
    let menu = !menu_actions.is_empty();
    let mut actions = div().flex().items_center().flex_shrink_0().gap(px(8.));
    if let Some(toggle) = toggle {
        actions = actions.child(switch(toggle, enabled, format!("Enable {}", row.name), cx));
    }
    if menu {
        let selector = menu_id.clone();
        actions = actions.child(
            components::form_button(menu_id, cx)
                .debug_selector(move || selector.to_string())
                .accessibility_label("Environment actions")
                .size(px(MENU_W))
                .p_0()
                .child(icon(icons::ELLIPSIS, 16., TEXT_2))
                .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
                    menu_actions
                        .iter()
                        .fold(menu.min_w(px(160.)), |menu, action| {
                            let action = action.clone();
                            let id = action.id.clone();
                            let label = action.label.clone();
                            menu.item(
                                PopupMenuItem::element(move |_, _| {
                                    text(label.clone(), 14., TEXT)
                                        .px(px(8.))
                                        .py(px(6.))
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
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .px(px(16.))
        .py(px(10.))
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(icon(icons::machine(here), 16., TEXT_2))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .flex_1()
                        .when(!enabled && !here, |identity| {
                            identity.opacity(0.5)
                        })
                        .child(text(row.name, 14., TEXT).font_weight(gpui::FontWeight::MEDIUM))
                        .child(text(
                            if here {
                                row.status.to_string()
                            } else {
                                format!("{} · {}", row.target, row.status)
                            },
                            12.,
                            TEXT_2,
                        ))
                        .children(row.detail.map(|detail| text(detail, 12., TEXT_2))),
                )
                .child(actions),
        )
        .children(row.sync.map(|sync| sync_line(sync, menu, cx)))
        .children(row.projects.map(|projects| {
            div()
                .flex()
                .items_end()
                .gap(px(8.))
                .pl(px(28.))
                .child(field(
                    "connection-projects-dir",
                    "Projects folder",
                    &projects.input,
                    false
                ))
                .child(
                    button("connection-projects-cancel", "Cancel", true, projects.cancel, cx)
                        .child(text("Cancel", 14., TEXT)),
                )
                .child(
                    button("connection-projects-save", "Save", true, projects.save, cx)
                        .child(text("Save", 14., TEXT)),
                )
        }))
        .children(row.removal.map(|(confirm, cancel)| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(text(
                    "Remove this environment? Remote agents will keep running.",
                    12.,
                    TEXT_2,
                ))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            button("connection-remove-cancel", "Cancel", true, cancel, cx)
                                .child(text("Cancel", 14., TEXT)),
                        )
                        .child(
                            button(
                                "connection-remove-confirm",
                                "Remove environment",
                                true,
                                confirm,
                                cx,
                            )
                            .child(text(
                                "Remove environment",
                                14.,
                                TEXT,
                            )),
                        ),
                )
        }))
}

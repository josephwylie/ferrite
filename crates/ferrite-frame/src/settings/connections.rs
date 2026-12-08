//! Settings › Connections: this app and each environment as a setting
//! card (`set_card`), the `+ Add` button under them, and the dialog that
//! pairs a new environment (`sheet::dialog`), over its own veil.

use super::*;
use ferrite_ui::frame::settings::{
    ConnectionAction, ConnectionForm, ConnectionMode, ConnectionRow, ConnectionSuggestions,
    ConnectionSync, WindowAct,
};
use ferrite_ui::{field, form, motion};
use gpui::component::input::InputState;
use gpui::component::ElementExt;
use gpui::{Entity, Focusable as _};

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

/// A labelled field (`field::text_field`) around the kit's input, bare, so
/// the field's box is the one drawn. Selected by `id`.
fn text_field(
    id: &'static str,
    label: &'static str,
    input: &Entity<InputState>,
    disabled: bool,
    window: &Window,
    cx: &App,
) -> Div {
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    let editor = gpui::Styled::h(
        Input::new(input)
            .appearance(false)
            .aria_label(label)
            .disabled(disabled),
        px(CTL),
    )
    .px(px(0.))
    .py(px(0.))
    .text_size(px(T_SM));
    div()
        .flex_1()
        .min_w_0()
        .debug_selector(move || id.into())
        .child(field::text_field(label.into(), editor, focused, "connection-field-focused"))
}

/// How to reach the environment: a setting card that presses, its mark
/// over its name and what it means; the chosen one `SEL` in a `LINE_2`
/// hairline.
fn mode_card(
    mode: ConnectionMode,
    selected: bool,
    busy: bool,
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
        .h(px(SET_H))
        .px(px(S5))
        .justify_start()
        .rounded(px(R_CARD))
        .shadow(components::inset_ring(if selected { LINE_2 } else { LINE }))
        .child(
            div()
                .flex()
                .items_center()
                .w_full()
                .gap(px(S5))
                .child(set_icon(glyph, None))
                .child(named(title, [sub_line(description).whitespace_normal()]).flex_1()),
        )
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            if !busy {
                choose(mode, window, cx);
            }
        })
}

/// The host field's suggestions, the float (`components::floating_surface`)
/// of menu rows (`menu::item_row`) under the field, or over it when the
/// room is above: each host, its address, and the chord that picks it.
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
        .children(list.message.map(ferrite_ui::menu::note))
        .child(
            div()
                .id("connection-host-suggestions-scroll")
                .max_h((height - px(2.0 * S2) - message_height).max(px(ROW)))
                .overflow_y_scroll()
                .track_scroll(&list.scroll)
                .children(list.rows.into_iter().enumerate().map(|(at, host)| {
                    let choose = choose.clone();
                    let mut item = MenuItem::new(host.label).detail(host.address);
                    if at < 9 {
                        item = item.shortcut(ferrite_ui::keymap::PLATFORM.chord(&(at + 1).to_string()));
                    }
                    ferrite_ui::menu::item_row(
                        ("connection-host-suggestion", at),
                        &item,
                        highlighted == Some(at),
                        false,
                    )
                    .debug_selector(move || format!("connection-host-suggestion-{at}"))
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

/// A dialog over its own veil (`sheet::veil`): `dialog` growing in over
/// `motion::DIALOG` (`darkening` the veil with it); a press on the veil
/// does `cancel`, one on the dialog stays there.
fn over_veil(id: &'static str, dialog: gpui::Stateful<Div>, cancel: WindowAct) -> gpui::Stateful<Div> {
    ferrite_ui::sheet::veil()
        .id(SharedString::from(format!("{id}-veil")))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            cancel(window, cx);
        })
        .child(motion::dialog_in(
            SharedString::from(format!("{id}-in")),
            dialog.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
        ))
}

/// `overlay`'s veil darkening in over `motion::DIALOG`, as the dialog on
/// it grows.
fn darkening(id: &'static str, overlay: gpui::Stateful<Div>) -> impl IntoElement {
    motion::veil_in(id, motion::DIALOG, overlay)
}

/// The dialog's close (`sheet::sheet_close`), doing `cancel`.
fn close_button(cancel: WindowAct, cx: &App) -> Button {
    ferrite_ui::sheet::sheet_close("connection-close", "Close", cx)
        .debug_selector(|| "connection-close".into())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            cancel(window, cx);
        })
}

/// The pairing dialog: its head, then how to reach the environment, its
/// fields and what the attempt says, over the footer's completing button;
/// and, while SSH asks to verify the host, that question's dialog over it.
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
    let host = text_field("connection-host", "SSH host or alias", &fields.host, busy, window, cx)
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
            .child(narrow.flex_none().w(px(narrow_w)))
    };
    let fields = match mode {
        ConnectionMode::Remote => div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(pair(
                text_field("connection-remote-host", "Host", &fields.remote_host, busy, window, cx),
                text_field(
                    "connection-pairing-code",
                    "Pairing code",
                    &fields.pairing_code,
                    busy,
                    window,
                    cx,
                ),
                10.0 * S6,
            ))
            .child(sub_line(
                "Paste a full pairing URL here to fill both fields automatically.",
            )),
        ConnectionMode::Ssh => div().flex().flex_col().gap(px(S4)).child(host).child(pair(
            text_field("connection-username", "Username", &fields.username, busy, window, cx),
            text_field("connection-port", "Port", &fields.port, busy, window, cx),
            7.0 * S6,
        )),
    };
    let submit_button = form::primary_button("connection-submit", if busy { doing } else { verb }, busy, cx)
        .debug_selector(|| "connection-submit".into())
        .accessibility_label(verb)
        .on_click({
            let submit = submit.clone();
            move |_, window, cx| {
                cx.stop_propagation();
                if !busy {
                    submit(window, cx);
                }
            }
        });
    let body = form::body()
        .child(sub_line(lead))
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
                        choose_mode.clone(),
                        cx,
                    ))
                    .child(mode_card(
                        ConnectionMode::Ssh,
                        mode == ConnectionMode::Ssh,
                        busy,
                        choose_mode,
                        cx,
                    )),
            )
        })
        .child(fields)
        .children(error.map(|error| {
            form::error_line(error).debug_selector(|| "connection-error".into())
        }))
        .children(warning.map(|warning| {
            sub_line(warning)
                .text_color(rgb(TEXT_2))
                .debug_selector(|| "connection-warning".into())
        }))
        .children(progress.map(|progress| {
            sub_line(progress)
                .text_color(rgb(TEXT_2))
                .debug_selector(|| "connection-progress".into())
        }));
    let dialog = ferrite_ui::sheet::dialog(form::WIDTH)
        .id("connection-dialog")
        .debug_selector(|| "connection-dialog".into())
        .max_h(gpui::relative(MODAL_VIEWPORT_FRACTION))
        .child(form::head(title.clone(), close_button(cancel.clone(), cx)))
        .child(body)
        .child(form::footer(div(), submit_button));
    let mut overlay = over_veil("connection", dialog, cancel.clone())
        .debug_selector(|| "connection-backdrop".into())
        .track_focus(&focus)
        .tab_group();
    if let Some(verification) = verification {
        let submit = verification.submit.clone();
        let confirm = verification.response.is_none();
        let dialog = ferrite_ui::sheet::dialog(form::COMPACT_WIDTH)
            .id("connection-verification")
            .debug_selector(|| "connection-verification".into())
            .max_h(gpui::relative(MODAL_VIEWPORT_FRACTION))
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
            .child(form::head(
                "SSH verification required".into(),
                close_button(cancel.clone(), cx),
            ))
            .child(
                form::body()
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
                        text_field(
                            "connection-response",
                            "Password or passphrase",
                            &response,
                            false,
                            window,
                            cx,
                        )
                    }))
                    .child(sub_line(verification.expires)),
            )
            .child(form::footer(
                div(),
                buttons()
                    .child(button(
                        "connection-cancel",
                        components::ButtonKind::Plain,
                        "Cancel",
                        true,
                        cancel.clone(),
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
            ));
        overlay = overlay.child(darkening(
            "connection-verification-veil",
            over_veil("connection-verification", dialog, cancel),
        ));
    }
    darkening("connection-veil", overlay).into_any_element()
}

/// The environments' group under its heading: a card for each, or one
/// that says there are none; then `+ Add`, and what the list says of
/// itself.
pub(super) fn group(group: &Group, window: &Window, cx: &App) -> Div {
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
                    .child(named(
                        "No saved remote environments",
                        [sub_line("Pair a remote backend to make it available in this client.")],
                    )),
            )
        })
        .children(rows.into_iter().map(|connection| row(connection, window, cx)))
        .children(add)
        .children(group.note.clone().map(sub_line))
        .children(
            form.and_then(|form| match form {
                ConnectionForm::Closed { error, .. } => error.clone(),
                _ => None,
            })
            .map(|error| {
                sub_line(error)
                    .text_color(rgb(DANGER))
                    .debug_selector(|| "connection-error".into())
            }),
        )
}

/// A switch on an environment's card (`components::toggle_button`): a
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

/// A remote environment's "Sync my setup" at its card's right, as the
/// prototype's card draws it: what may be said to the sync, its name in
/// 12px `TEXT_3`, and its switch.
fn sync_controls(sync: ConnectionSync, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(S5))
        .children((!sync.actions.is_empty()).then(|| {
            buttons().children(sync.actions.into_iter().map(|action| {
                button(
                    action.id.clone(),
                    components::ButtonKind::Plain,
                    action.label,
                    action.enabled,
                    action.act,
                    cx,
                )
            }))
        }))
        // A sign-in is each computer's own (ADR 0050).
        .child(
            div()
                .id(SharedString::from(format!("{}-label", sync.toggle.id)))
                .flex_shrink_0()
                .tooltip(ferrite_ui::menu::tooltip(
                    "Skills, plugins and settings sync. Each computer keeps its own sign-in.",
                ))
                .child(sub_line("Sync my setup")),
        )
        .child(switch(sync.toggle, sync.on, "Sync my setup".into(), cx))
}

/// A remote environment's menu (`⋯`): every verb it takes, in the kit's
/// float of menu rows.
fn actions_menu(id: SharedString, actions: Vec<ConnectionAction>, cx: &App) -> impl IntoElement {
    components::icon_frame(
        id,
        components::IconSize::Standard,
        "Environment actions",
        components::IconState::Plain,
        cx,
        |ink| {
            icons::icon(icons::ELLIPSIS, ICON, TEXT)
                .text_color(ink)
                .into_any_element()
        },
    )
    .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
        actions.iter().fold(menu.min_w(px(MENU_W)), |menu, action| {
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
    })
}

/// An environment's card, the prototype's `.set`: its mark with where it
/// stands on the corner, its name over how it is reached and where it and
/// its sync stand (and why it is stuck), then its sync and its menu, or,
/// for this computer, its switch. Under them, its projects folder while it
/// is being changed and the removal while it is being confirmed.
pub(super) fn row(row: ConnectionRow, window: &Window, cx: &App) -> Div {
    let here = row.target.is_empty();
    let menu_id: SharedString = row
        .actions
        .first()
        .and_then(|action| action.id.rsplit('-').next())
        .map(|index| format!("connection-menu-{index}"))
        .unwrap_or_else(|| "connection-menu-local".into())
        .into();
    let reach = if here {
        row.status.to_string()
    } else {
        format!("{} · {}", row.target, row.status)
    };
    // Where the sync stands takes only the room left beside how the
    // environment is reached: its status is the row's to say first.
    let sync_status = row.sync.as_ref().map(|sync| {
        let selector = format!("{}-status", sync.toggle.id);
        div()
            .flex()
            .flex_1()
            .items_center()
            .gap(px(CH))
            .min_w_0()
            .child(sub_line("\u{b7}"))
            .child(
                sub_line(sync.status.clone())
                    .truncate()
                    .when(sync.failed, |status| status.text_color(rgb(DANGER)))
                    .debug_selector(move || selector.clone()),
            )
    });
    let reached = div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(px(CH))
        .child(sub_line(reach).truncate())
        .children(sync_status);
    let mut end = div().flex().items_center().flex_shrink_0().gap(px(S5));
    if let Some(sync) = row.sync {
        end = end.child(sync_controls(sync, cx));
    }
    if here {
        end = end.children(row.actions.into_iter().next().map(|toggle| {
            let label = format!("Enable {}", row.name);
            switch(toggle, row.enabled, label, cx)
        }));
    } else if !row.actions.is_empty() {
        end = end.child(actions_menu(menu_id, row.actions, cx));
    }
    let line = div()
        .flex()
        .items_center()
        .w_full()
        .gap(px(S5))
        .child(set_icon(icons::machine(here), row.mark))
        .child(named(row.name, [reached].into_iter().chain(row.detail.map(sub_line))).flex_1())
        .child(end);
    let under = |content: Div| div().flex().items_end().w_full().gap(px(S4)).pl(px(SET_ICON + S5)).child(content);
    set_card()
        .flex_col()
        .justify_center()
        .child(line)
        .children(row.projects.map(|projects| {
            under(text_field(
                "connection-projects-dir",
                "Projects folder",
                &projects.input,
                false,
                window,
                cx,
            ))
            .child(
                buttons()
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
                    )),
            )
        }))
        .children(row.removal.map(|(confirm, cancel)| {
            under(
                sub_line("Remove this environment? Remote agents will keep running.").flex_1(),
            )
            .items_center()
            .child(
                buttons()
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
                    )),
            )
        }))
}

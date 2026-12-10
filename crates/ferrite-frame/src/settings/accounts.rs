//! Settings › Accounts (ADR 0055): each provider's accounts in a list, under
//! its badge and its `+`, beside the selected account: who it is, Make
//! active or that it is, its `⋯`, its usage and where each Machine stands
//! with it.

use super::*;
use ferrite_ui::form;
use ferrite_ui::frame::settings::{
    AccountDetail, AccountGroup, AccountMachine, AccountMenu, AccountRow, AccountsPage, Tone,
    UsageWindow,
};

/// The page: the list, at the nav's narrowest (an email and its tick), a
/// hairline, then the detail.
pub(super) fn page(page: AccountsPage, cx: &App) -> Div {
    let AccountsPage { groups, detail } = page;
    let list = div()
        .id("accounts-list")
        .debug_selector(|| "accounts-list".into())
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(S5))
        .w(px(NAV_MIN_W))
        .min_h_0()
        .overflow_y_scroll()
        .py(px(S4))
        .px(px(S2))
        .border_r(px(HAIRLINE_W))
        .border_color(LINE)
        .children(groups.into_iter().map(|group| provider_group(group, cx)));
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(list)
        .children(detail.map(|detail| self::detail(detail, cx)))
}

/// A provider's group: its badge, its name and its `+`, then its rows.
fn provider_group(group: AccountGroup, cx: &App) -> Div {
    let AccountGroup { provider, add, rows } = group;
    let title = ferrite_ui::provider::title(provider);
    // Its name in an id: `claude`.
    let slug = title.to_ascii_lowercase();
    let add_id = format!("account-add-{slug}");
    let head = div()
        .flex()
        .items_center()
        .gap(px(S4))
        .h(px(CTL))
        .pl(px(S4))
        .child(ferrite_ui::provider::badge(provider))
        .child(sub_line(title).flex_1())
        .child(
            components::icon_button(
                add_id.clone(),
                icons::PLUS,
                components::IconSize::Compact,
                format!("Add a {title} account"),
                cx,
            )
            .debug_selector(move || add_id.clone())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                add(window, cx);
            }),
        );
    div()
        .flex()
        .flex_col()
        .child(head)
        .children(rows.into_iter().enumerate().map(|(at, row)| account_row(&slug, at, row, cx)))
}

/// An account in the list: its name, then its weekly use once tight, or its
/// tick while it is active.
fn account_row(slug: &str, at: usize, row: AccountRow, cx: &App) -> Button {
    let AccountRow {
        name,
        active,
        tight,
        selected,
        select,
    } = row;
    let id = format!("account-row-{slug}-{at}");
    let tick = format!("account-active-{slug}-{at}");
    let warn = format!("account-tight-{slug}-{at}");
    let content = div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(S4))
        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
        .children(tight.map(|tight| {
            components::tabular(
                div()
                    .debug_selector(move || warn.clone())
                    .flex_shrink_0()
                    .text_color(rgb(WARN))
                    .child(tight),
            )
        }))
        .children(active.then(|| {
            div()
                .debug_selector(move || tick.clone())
                .flex_shrink_0()
                .child(icons::icon(icons::CHECK, ICON, TEXT_2))
        }));
    components::row_button(SharedString::from(id.clone()), content, selected, cx)
        .debug_selector(move || id.clone())
        .accessibility_label(name)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            select(window, cx);
        })
}

/// The selected account.
fn detail(detail: AccountDetail, cx: &App) -> gpui::Stateful<Div> {
    let AccountDetail {
        provider,
        name,
        plan,
        make_active,
        menu,
        read,
        windows,
        machines,
    } = detail;
    let activation = match make_active {
        Some(make_active) => form::primary_button("account-make-active", "Make active", false, cx)
            .debug_selector(|| "account-make-active".into())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                make_active(window, cx);
            })
            .into_any_element(),
        None => div()
            .debug_selector(|| "account-is-active".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(S2))
            .child(icons::icon(icons::CHECK, ICON, OK))
            .child(sub_line("Active").text_color(rgb(TEXT_2)))
            .into_any_element(),
    };
    let menu = match menu {
        AccountMenu::None => None,
        AccountMenu::Actions(actions) => Some(
            actions_menu("account-menu".into(), "Account actions", actions, cx).into_any_element(),
        ),
        AccountMenu::Confirm { cancel, confirm } => Some(
            buttons()
                .child(
                    components::ghost_button("account-remove-cancel", "Cancel", cx)
                        .debug_selector(|| "account-remove-cancel".into())
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            cancel(window, cx);
                        }),
                )
                .child(
                    form::destructive_button("account-remove-confirm", "Remove", false, cx)
                        .debug_selector(|| "account-remove-confirm".into())
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            confirm(window, cx);
                        }),
                )
                .into_any_element(),
        ),
    };
    let head = div()
        .flex()
        .items_center()
        .gap(px(S4))
        .min_h(px(CTL))
        .child(ferrite_ui::provider::badge(provider))
        .child(
            components::text_ui()
                .debug_selector(|| "account-name".into())
                .min_w_0()
                .truncate()
                .font_weight(W_LABEL)
                .child(name),
        )
        .children(plan.map(|plan| sub_line(plan).flex_shrink_0().debug_selector(|| "account-plan".into())))
        .child(div().flex_1())
        .child(buttons().child(activation).children(menu));
    let usage_head = div()
        .flex()
        .items_center()
        .justify_between()
        .child(heading("Usage"))
        .child(sub_line(read).debug_selector(|| "account-usage-read".into()));
    let usage = (!windows.is_empty()).then(|| {
        div()
            .flex()
            .gap(px(S6))
            .px(px(S5))
            .py(px(S4))
            .rounded(px(R_CARD))
            .shadow(components::inset_ring(LINE))
            .children(windows.into_iter().map(usage_window))
    });
    let machine_rows = div()
        .flex()
        .flex_col()
        .rounded(px(R_CARD))
        .shadow(components::inset_ring(LINE))
        .children(
            machines
                .into_iter()
                .enumerate()
                .map(|(at, machine)| machine_row(at, machine, cx)),
        );
    div()
        .id("account-detail")
        .debug_selector(|| "account-detail".into())
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .p(px(S7))
        .gap(px(S4))
        .child(head)
        .child(usage_head.mt(px(S4)))
        .children(usage)
        .child(heading("Machines").mt(px(S4)))
        .child(machine_rows)
}

/// A usage window: its name and the share used, its meter, when it resets.
fn usage_window(window: UsageWindow) -> Div {
    let UsageWindow {
        name,
        used,
        percent,
        tight,
        resets,
    } = window;
    let selector = format!("account-usage-{}", name.to_ascii_lowercase());
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .debug_selector(move || selector.clone())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S4))
                .child(components::text_ui().flex_1().min_w_0().truncate().child(name))
                .child(components::tabular(
                    components::text_ui()
                        .flex_shrink_0()
                        .text_color(rgb(if tight { WARN } else { TEXT_3 }))
                        .child(percent),
                )),
        )
        .child(components::meter(used, if tight { WARN } else { TEXT_2 }).mt(px(METER_TOP)))
        .children(resets.map(|resets| sub_line(resets).mt(px(S3))))
}

/// A Machine's line: its mark, its name, where the account stands there,
/// then Sign in where its CLI is signed out. A hairline over every line but
/// the first.
fn machine_row(at: usize, machine: AccountMachine, cx: &App) -> Div {
    let AccountMachine {
        name,
        tone,
        status,
        sign_in,
    } = machine;
    let (hue, ink) = match tone {
        Tone::Good => (OK, TEXT_3),
        Tone::Warn => (WARN, WARN),
        Tone::Bad => (DANGER, DANGER),
        Tone::Quiet => (TEXT_3, TEXT_3),
    };
    let sign_in_id = format!("account-sign-in-{at}");
    div()
        .debug_selector(move || format!("account-machine-{at}"))
        .flex()
        .items_center()
        .gap(px(S5))
        .min_h(px(CTL))
        .px(px(S5))
        .py(px(S3))
        .when(at > 0, |row| row.border_t(px(HAIRLINE_W)).border_color(LINE))
        .child(status_mark::dot(hue))
        .child(components::text_ui().flex_1().min_w_0().truncate().child(name))
        .child(
            sub_line(status)
                .debug_selector(move || format!("account-machine-status-{at}"))
                .min_w_0()
                .truncate()
                .text_color(rgb(ink)),
        )
        .children(sign_in.map(|sign_in| {
            components::ghost_button(SharedString::from(sign_in_id.clone()), "Sign in", cx)
                .debug_selector(move || sign_in_id.clone())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    sign_in(window, cx);
                })
        }))
}

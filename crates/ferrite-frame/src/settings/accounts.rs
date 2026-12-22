//! Settings › Accounts (ADR 0055, 0056): each provider's accounts in a
//! list, then the servers the operator hosts, each group under its mark and
//! its `+`, beside the one selected: its mark, its name and its `⋯`, then
//! an account's Make active and usage or a server's address and models,
//! and where each Machine stands with it.

use super::*;
use ferrite_ui::components::Tip as _;
use ferrite_ui::form;
use ferrite_ui::frame::settings::{
    AccountDetail, AccountGroup, AccountMachine, AccountMenu, AccountRow, AccountsPage, DetailBody, Fact, Frees,
    RowEnd, Tone, UsageWindow,
};
use ferrite_ui::provider::Origin;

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
        .children(groups.into_iter().map(|group| self::group(group, cx)));
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(list)
        .children(detail.map(|detail| self::detail(detail, cx)))
}

/// A group: its mark, its name and its `+`, then its rows.
fn group(group: AccountGroup, cx: &App) -> Div {
    let AccountGroup { origin, add, rows } = group;
    let slug = origin.word();
    let add_id = format!("account-add-{slug}");
    let add_label = match origin {
        Origin::Provider(_) => format!("Add a {} account", origin.title()),
        Origin::SelfHosted => "Add a self-hosted server".to_string(),
    };
    let head = div()
        .flex()
        .items_center()
        .gap(px(S4))
        .h(px(CTL))
        .pl(px(S4))
        .child(origin.badge())
        .child(sub_line(origin.title()).flex_1())
        .child(
            components::icon_button(add_id.clone(), icons::PLUS, components::IconSize::Compact, add_label, cx)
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
        .children(rows.into_iter().enumerate().map(|(at, row)| account_row(slug, at, row, cx)))
}

/// A row: its name, then an account's weekly use once tight and its tick
/// while it is active, or a server's count of models.
fn account_row(slug: &str, at: usize, row: AccountRow, cx: &App) -> Button {
    let AccountRow {
        name,
        end,
        selected,
        select,
    } = row;
    let id = format!("account-row-{slug}-{at}");
    let end: Vec<AnyElement> = match end {
        RowEnd::Account { active, tight } => {
            let tick = format!("account-active-{slug}-{at}");
            let warn = format!("account-tight-{slug}-{at}");
            let tight = tight.map(|tight| {
                components::tabular(
                    div()
                        .debug_selector(move || warn.clone())
                        .flex_shrink_0()
                        .text_color(rgb(WARN))
                        .child(tight),
                )
                .into_any_element()
            });
            let active = active.then(|| {
                div()
                    .debug_selector(move || tick.clone())
                    .flex_shrink_0()
                    .child(icons::icon(icons::CHECK, ICON, TEXT_2))
                    .into_any_element()
            });
            tight.into_iter().chain(active).collect()
        }
        RowEnd::Models { count, refreshing } => {
            let models = format!("account-models-{slug}-{at}");
            let count = match refreshing {
                true => components::shimmer(count, TEXT_3),
                false => count.into_any_element(),
            };
            vec![components::tabular(
                div()
                    .debug_selector(move || models.clone())
                    .flex_shrink_0()
                    .text_color(rgb(TEXT_3))
                    .child(count),
            )
            .into_any_element()]
        }
    };
    let content = div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(S4))
        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
        .children(end);
    components::row_button(SharedString::from(id.clone()), content, selected, cx)
        .debug_selector(move || id.clone())
        .accessibility_label(name)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            select(window, cx);
        })
}

/// The one selected: its head, then what it is, then its Machines.
fn detail(detail: AccountDetail, cx: &App) -> gpui::Stateful<Div> {
    let AccountDetail {
        origin,
        name,
        menu,
        body,
        machines,
    } = detail;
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
    let (plan, activation, parts) = match body {
        DetailBody::Account {
            plan,
            make_active,
            read,
            windows,
        } => (plan, Some(activation(make_active, cx)), read.map(|read| usage(read, windows)).unwrap_or_default()),
        DetailBody::Endpoint {
            facts,
            frees,
            rest,
            models,
            refreshing,
            refused,
        } => (None, None, served(facts, frees, rest, models, refreshing, refused, cx)),
    };
    let head = div()
        .flex()
        .items_center()
        .gap(px(S4))
        .min_h(px(CTL))
        .child(origin.badge())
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
        .child(buttons().children(activation).children(menu));
    let machine_rows = card().children(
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
        .children(parts)
        .child(heading("Machines").mt(px(S4)))
        .child(machine_rows)
}

/// An account's Make active, or that it is.
fn activation(make_active: Option<ferrite_ui::frame::settings::WindowAct>, cx: &App) -> AnyElement {
    match make_active {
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
    }
}

/// An account's usage: when it was read, then its windows' meters.
fn usage(read: SharedString, windows: Vec<UsageWindow>) -> Vec<AnyElement> {
    let head = div()
        .flex()
        .items_center()
        .justify_between()
        .mt(px(S4))
        .child(heading("Usage"))
        .child(sub_line(read).debug_selector(|| "account-usage-read".into()));
    let meters = (!windows.is_empty()).then(|| {
        div()
            .grid()
            .grid_cols(if windows.len() == 2 { 2 } else { 1 })
            .gap_x(px(S6))
            .gap_y(px(S5))
            .px(px(S5))
            .py(px(S4))
            .rounded(px(R_CARD))
            .shadow(components::inset_ring(LINE))
            .children(windows.into_iter().map(usage_window))
            .into_any_element()
    });
    std::iter::once(head.into_any_element()).chain(meters).collect()
}

/// A server's facts, its "Free the GPU when idle" switch and when it is
/// rested, then the models it serves, working while it is asked again, and
/// why the last ask failed.
fn served(
    facts: Vec<Fact>,
    frees: Option<Frees>,
    rest: Option<SharedString>,
    models: Vec<SharedString>,
    refreshing: bool,
    refused: Option<SharedString>,
    cx: &App,
) -> Vec<AnyElement> {
    let count = facts.len();
    let frees = frees.map(|Frees { on, after, toggle }| {
        line(count)
            .child(components::text_ui().flex_1().min_w_0().truncate().child("Free the GPU when idle"))
            .child(sub_line(after).flex_shrink_0().debug_selector(|| "endpoint-frees-after".into()))
            .child(super::connections::switch(toggle, on, "Free the GPU when idle".into(), cx))
    });
    let at = count + usize::from(frees.is_some());
    let rest = rest.map(|rest| {
        line(at).child(sub_line(rest).min_w_0().truncate().debug_selector(|| "endpoint-rest".into()))
    });
    let facts = facts.into_iter().enumerate().map(|(at, fact)| {
        let Fact { title, value, command } = fact;
        let selector = format!("endpoint-{}", title.split(' ').next().unwrap_or(title).to_ascii_lowercase());
        let face = sub_line(value.clone()).min_w_0().truncate();
        let value = match command {
            true => div()
                .id(SharedString::from(selector.clone()))
                .min_w_0()
                .tooltip(ferrite_ui::menu::tooltip(value))
                .child(face.font_family(FONT_CODE))
                .into_any_element(),
            false => face.into_any_element(),
        };
        line(at)
            .child(components::text_ui().flex_shrink_0().child(title))
            .child(div().flex_1())
            .child(div().debug_selector(move || selector.clone()).flex().min_w_0().child(value))
    });
    let models = models.into_iter().enumerate().map(|(at, model)| {
        let face = match refreshing {
            true => components::shimmer(model, TEXT),
            false => model.into_any_element(),
        };
        line(at)
            .debug_selector(move || format!("endpoint-model-{at}"))
            .child(components::text_ui().min_w_0().truncate().child(face))
    });
    [
        card().children(facts).children(frees).children(rest).into_any_element(),
        heading("Models").mt(px(S4)).into_any_element(),
        card()
            .debug_selector(move || if refreshing { "endpoint-models-refreshing" } else { "endpoint-models" }.into())
            .children(models)
            .into_any_element(),
    ]
    .into_iter()
    .chain(refused.map(|said| {
        form::error_line(said)
            .debug_selector(|| "endpoint-refused".into())
            .into_any_element()
    }))
    .collect()
}

/// A card of lines, the detail's frame for its facts, models and Machines.
fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(R_CARD))
        .shadow(components::inset_ring(LINE))
}

/// A line of a card: `CTL` at least, a hairline over every line but the
/// first.
fn line(at: usize) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(S5))
        .min_h(px(CTL))
        .px(px(S5))
        .py(px(S3))
        .when(at > 0, |row| row.border_t(px(HAIRLINE_W)).border_color(LINE))
}

/// A usage window: its name and the share used, its meter, when it resets.
fn usage_window(window: UsageWindow) -> Div {
    let UsageWindow {
        name,
        used,
        pace,
        percent,
        tight,
        resets,
    } = window;
    let selector = format!("account-usage-{}", name.to_ascii_lowercase());
    let mark = SharedString::from(format!("{selector}-pace"));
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
                .child(components::text_ui().id(name.clone()).flex_1().min_w_0().truncate().tip(name.clone()).child(name))
                .child(components::tabular(
                    components::text_ui()
                        .flex_shrink_0()
                        .text_color(rgb(if tight { WARN } else { TEXT_3 }))
                        .child(percent),
                )),
        )
        .child(components::paced_meter(mark, used, if tight { WARN } else { TEXT_2 }, pace, SURFACE).mt(px(METER_TOP)))
        .children(resets.map(|resets| sub_line(resets).mt(px(S3))))
}

/// A Machine's line: its mark, its name, where the account stands there,
/// why under the pointer when it is known, then Sign in where its CLI is
/// signed out.
fn machine_row(at: usize, machine: AccountMachine, cx: &App) -> Div {
    let AccountMachine {
        name,
        tone,
        status,
        why,
        sign_in,
    } = machine;
    let (hue, ink) = match tone {
        Tone::Good => (OK, TEXT_3),
        Tone::Warn => (WARN, WARN),
        Tone::Bad => (DANGER, DANGER),
        Tone::Quiet => (TEXT_3, TEXT_3),
    };
    let sign_in_id = format!("account-sign-in-{at}");
    let status = sub_line(status)
        .debug_selector(move || format!("account-machine-status-{at}"))
        .min_w_0()
        .truncate()
        .text_color(rgb(ink));
    let status = match why {
        Some(why) => div()
            .id(SharedString::from(format!("account-machine-why-{at}")))
            .debug_selector(move || format!("account-machine-why-{at}"))
            .min_w_0()
            .tooltip(ferrite_ui::menu::tooltip(why))
            .child(status)
            .into_any_element(),
        None => status.into_any_element(),
    };
    line(at)
        .debug_selector(move || format!("account-machine-{at}"))
        .child(status_mark::dot(hue))
        .child(components::text_ui().flex_1().min_w_0().truncate().child(name))
        .child(status)
        .children(sign_in.map(|sign_in| {
            components::ghost_button(SharedString::from(sign_in_id.clone()), "Sign in", cx)
                .debug_selector(move || sign_in_id.clone())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    sign_in(window, cx);
                })
        }))
}

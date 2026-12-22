//! Limits: every account's allowance windows. An account is listed as
//! Settings › Accounts lists it (`accounts::usages`), so one that several
//! linked computers hold is one row, read by whichever read it last. Each
//! window is a line: its name, its meter with the pace mark, the share used
//! and when it resets.

use std::time::{Duration, SystemTime};

use ferrite_core::RateLimitWindow;
use ferrite_core::provider::Provider;
use ferrite_ui::components::{Tip as _, ghost_button, paced_meter, tabular};
use ferrite_ui::theme::*;
use gpui::component::button::Button;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, Pixels, SharedString, TextStyle, Window, div, px, rgb};

use super::{UsageEvent, UsageView};
use crate::accounts::{AccountUsage, Key, percent, read_ago, tight};

/// An account's name takes the sidebar's width and its windows the
/// transcript's, down to a docked Thread's; under that they stand below it.
pub(super) const ACCOUNT_W: f32 = SIDEBAR_W;
pub(super) const WINDOWS_W: f32 = TX_W;
const WINDOWS_MIN_W: f32 = DOCK_THREAD_MIN_W;
/// The least a window's meter gives way to its name; its share and reset
/// time.
pub(super) const METER_MIN_W: f32 = MODEL_PICKER_RAIL_W;
const SHARE_W: f32 = AGE_W + S4;
const RESET_W: f32 = MODEL_PICKER_RAIL_W;

/// Each provider's accounts, a provider with none left out.
pub(super) fn limits(
    accounts: &[AccountUsage],
    window: &Window,
    now: SystemTime,
    cx: &Context<UsageView>,
) -> Div {
    let names_w = names_width(accounts, window);
    div().flex().flex_col().gap(px(S6)).children(
        Provider::ALL
            .into_iter()
            .filter_map(|provider| section(provider, accounts, names_w, now, cx)),
    )
}

/// What the longest window name on the page takes, so every meter starts at
/// one edge and no name is cut while there is room.
fn names_width(accounts: &[AccountUsage], window: &Window) -> Pixels {
    let style = TextStyle {
        font_family: FONT_UI.into(),
        ..window.text_style()
    };
    let width = |name: String| {
        let run = style.to_run(name.len());
        let text = window.text_system();
        text.shape_line(name.into(), px(T_SM), &[run], None).width
    };
    accounts
        .iter()
        .flat_map(|account| account.limits.iter())
        .map(|limit| width(limit.window.name()))
        .fold(px(0.), Pixels::max)
        .ceil()
}

/// A provider's accounts under its name, with their count past one; none
/// where it has none.
fn section(
    provider: Provider,
    accounts: &[AccountUsage],
    names_w: Pixels,
    now: SystemTime,
    cx: &Context<UsageView>,
) -> Option<Div> {
    let accounts: Vec<_> = accounts
        .iter()
        .filter(|account| account.provider == provider)
        .collect();
    if accounts.is_empty() {
        return None;
    }
    let head = div()
        .h(px(ROW))
        .flex()
        .items_center()
        .gap(px(S4))
        .text_color(rgb(TEXT_2))
        .child(ferrite_ui::provider::badge(provider))
        .child(
            div()
                .font_weight(W_LABEL)
                .child(ferrite_ui::provider::title(provider)),
        )
        .when(accounts.len() > 1, |head| {
            head.child(tabular(
                div()
                    .text_color(rgb(TEXT_3))
                    .child(accounts.len().to_string()),
            ))
        });
    let word = ferrite_ui::provider::word(provider);
    Some(
        div().flex().flex_col().child(head).children(
            accounts
                .into_iter()
                .enumerate()
                .map(|(at, usage)| account(format!("usage-{word}-{at}"), usage, names_w, now, cx)),
        ),
    )
}

/// An account: its name, which says under the pointer when it was read,
/// its plan, and a line for each window; the lines go under the name where
/// the page is narrow. Windows read before the sign-in expired stay, with
/// the way to sign in under the name.
fn account(
    id: String,
    usage: &AccountUsage,
    names_w: Pixels,
    now: SystemTime,
    cx: &Context<UsageView>,
) -> Div {
    let selector = id.clone();
    let name = div()
        .id(SharedString::from(format!("{id}-name")))
        .min_w_0()
        .truncate()
        .text_color(rgb(TEXT))
        .child(usage.name.clone());
    let name = match read_ago(&usage.limits, now) {
        Some(read) => name.tip(read),
        None => name,
    };
    let mut sign_in = usage.expired.then(|| sign_in(&id, usage.key.clone(), cx));
    let windows: Vec<AnyElement> = if usage.limits.is_empty() {
        let word =
            |word: &'static str| div().text_color(rgb(TEXT_3)).child(word).into_any_element();
        vec![match sign_in.take() {
            _ if usage.reading => word("Reading\u{2026}"),
            Some(sign_in) => sign_in.into_any_element(),
            None => word("Not reported"),
        }]
    } else {
        usage
            .limits
            .iter()
            .map(|limit| window(&id, limit, names_w, now).into_any_element())
            .collect()
    };
    div()
        .debug_selector(move || selector)
        .flex()
        .flex_wrap()
        .gap_x(px(S6))
        .py(px(S4))
        .border_t(px(HAIRLINE_W))
        .border_color(LINE)
        .child(
            div()
                .w(px(ACCOUNT_W))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .child(
                    div().flex().items_start().gap(px(S4)).child(name).children(
                        usage
                            .plan
                            .clone()
                            .map(|plan| div().flex_shrink_0().text_color(rgb(TEXT_3)).child(plan)),
                    ),
                )
                .children(sign_in),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(WINDOWS_MIN_W))
                .flex()
                .flex_col()
                .children(windows),
        )
}

/// Opens the account in Settings, where its sign-in is; as high as a line.
fn sign_in(account: &str, key: Key, cx: &Context<UsageView>) -> Button {
    let id = format!("{account}-sign-in");
    ghost_button(SharedString::from(id.clone()), "Sign in again", cx)
        .debug_selector(move || id.clone())
        .h(px(LH_LG))
        .self_start()
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.stop_propagation();
            cx.emit(UsageEvent::SignIn(key.clone()));
        }))
}

/// A window's line. Its reset time says under the pointer the date and how
/// long is left.
fn window(account: &str, limit: &RateLimitWindow, names_w: Pixels, now: SystemTime) -> Div {
    let name = limit.window.name();
    let id = format!("{account}-{}", name.to_lowercase());
    let ink = if tight(limit.used_fraction) {
        WARN
    } else {
        TEXT_2
    };
    let mark = SharedString::from(format!("{id}-pace"));
    let (named, meter) = (format!("{id}-name"), format!("{id}-meter"));
    let resets = limit.remaining(now).map(|left| {
        let at = now + left;
        let selector = format!("{id}-resets");
        tabular(
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .truncate()
                .tip(reset_fact(at, left))
                .child(ferrite_core::clock::day_label(at, now)),
        )
    });
    div()
        .debug_selector(move || id)
        .flex()
        .items_center()
        .gap(px(S5))
        .child(
            div()
                .id(SharedString::from(named.clone()))
                .debug_selector(move || named)
                .w(names_w)
                .min_w_0()
                .truncate()
                .text_color(rgb(TEXT_2))
                .when(limit.window.scope.is_some(), |scoped| {
                    scoped.tip(name.clone())
                })
                .child(name),
        )
        .child(
            div()
                .debug_selector(move || meter)
                .flex_1()
                .min_w(px(METER_MIN_W))
                .child(paced_meter(
                    mark,
                    limit.used_fraction,
                    ink,
                    limit.pace(now),
                    SURFACE,
                )),
        )
        .child(tabular(
            div()
                .w(px(SHARE_W))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .text_color(rgb(TEXT))
                .child(percent(limit.used_fraction)),
        ))
        .child(
            div()
                .w(px(RESET_W))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .text_color(rgb(TEXT_3))
                .children(resets),
        )
}

/// `9:00 am, 24th December 2026 · 1d 20h left`.
fn reset_fact(at: SystemTime, left: Duration) -> String {
    let minutes = left.as_secs().div_ceil(60);
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    let left = match (days, hours) {
        (0, 0) => format!("{minutes}m"),
        (0, _) => format!("{hours}h {minutes}m"),
        _ => format!("{days}d {hours}h"),
    };
    format!(
        "{} \u{b7} {left} left",
        ferrite_core::clock::day_aware_tooltip(at.into())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reset_says_its_date_and_what_is_left() {
        let at = ferrite_core::clock::parse_stamp("2026-12-24T09:00:00Z").unwrap();
        let left = |secs| reset_fact(at, Duration::from_secs(secs));
        assert!(left(86_400 + 20 * 3_600).ends_with("December 2026 \u{b7} 1d 20h left"));
        assert!(left(3 * 3_600 + 5 * 60).ends_with("3h 5m left"));
        assert!(left(90).ends_with("2m left"));
    }
}

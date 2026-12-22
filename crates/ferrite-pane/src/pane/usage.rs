//! Context and plan usage: the Overview's Context reading and the
//! Composer footer's plan-usage ring with its popover.

use super::*;
use ferrite_core::account::Account;
use ferrite_ui::components::MenuItem;
use ferrite_core::{ContextDetails, RateLimitWindow, RateLimits};

/// What a Composer's usage ring and its card read: the windows of the
/// account shown, its plan where it was named, and the accounts its Thread
/// could run on while it has a choice.
#[derive(Clone, Default)]
pub struct PlanUsage {
    pub limits: RateLimits,
    pub plan: Option<SharedString>,
    pub accounts: Option<AccountChoices>,
}

/// A Thread's choice of account (ADR 0055): `Follow active`, then each
/// account it could run on. Only where there is a choice: one account to
/// run on is none.
#[derive(Clone)]
pub struct AccountChoices {
    /// The active account's name, after `Follow active`.
    active: SharedString,
    accounts: Vec<AccountChoice>,
    /// The account it is pinned to; `None` follows the active account.
    pin: Option<Account>,
}

/// One account a Thread could run on, named as Settings › Accounts names it.
#[derive(Clone)]
pub struct AccountChoice {
    pub account: Account,
    pub name: SharedString,
    /// Its weekly use, where it reported one.
    pub weekly: Option<f32>,
}

impl AccountChoices {
    /// The choice among `accounts`, none with fewer than two.
    pub fn offered(active: SharedString, accounts: Vec<AccountChoice>, pin: Option<Account>) -> Option<Self> {
        (accounts.len() > 1).then_some(Self { active, accounts, pin })
    }

    /// How many rows: `Follow active` and each account.
    pub fn rows(&self) -> usize {
        self.accounts.len() + 1
    }

    /// What pressing row `at` pins: `Some(None)` follows.
    pub fn pick(&self, at: usize) -> Option<Option<Account>> {
        match at {
            0 => Some(None),
            at => Some(Some(self.accounts.get(at - 1)?.account.clone())),
        }
    }

    /// The row ticked: the pinned account's, else `Follow active`.
    pub fn ticked(&self) -> usize {
        self.pin
            .as_ref()
            .and_then(|pin| self.accounts.iter().position(|choice| &choice.account == pin))
            .map_or(0, |at| at + 1)
    }
}

/// The footer's plan-usage ring (Claude's): the fullest window of the
/// account shown, drawn round a `CONTEXT_RING` circle in an icon button's
/// square (`components::icon_frame`, the prototype's `.ib`). Under the
/// pointer its tooltip reads that window in one line (`Weekly:
/// 17% · Resets Tue 3:30 pm`); `press` opens its card
/// (`plan_usage_card`) through `door`, which the box wears while it is up.
/// None while no window is reported and there is no account to choose: no
/// reading is invented. Context fill is the side panel's.
pub fn plan_usage_ring(
    id: impl Into<gpui::ElementId>,
    usage: &PlanUsage,
    door: components::MenuDoor,
    press: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    cx: &gpui::App,
) -> Option<impl IntoElement> {
    let now = ferrite_core::clock::system_time();
    let fullest = usage.limits.iter().max_by(|a, b| a.used_fraction.total_cmp(&b.used_fraction));
    if fullest.is_none() && usage.accounts.is_none() {
        return None;
    }
    let used = fullest.map_or(0., |limit| limit.used_fraction.clamp(0., 1.));
    let tip = match fullest {
        Some(limit) => std::iter::once(format!("{}: {}", limit.window.name(), percent(used)))
            .chain(reset_label(limit, now).map(|reset| reset.to_string()))
            .collect::<Vec<_>>()
            .join(" \u{b7} "),
        None => "Plan usage".into(),
    };
    let id = id.into();
    let ring = gpui::ElementId::NamedChild(std::sync::Arc::new(id.clone()), "ring".into());
    let state = match door.up() {
        true => components::IconState::Open,
        false => components::IconState::Plain,
    };
    let trigger = components::icon_trigger(
        SharedString::from(id.to_string()),
        components::IconSize::Standard,
        "Plan usage",
        state,
        cx,
        |_| UsageRing { id: ring, fraction: used }.into_any_element(),
        press,
    )
    .debug_selector(|| "plan-usage-ring".into())
    .tip_unless_open(door.up(), tip);
    Some(door.hung(div().flex().child(trigger)))
}

/// The ring's reading: the fullest window reported, or None.
pub fn plan_usage_fraction(limits: &RateLimits) -> Option<f32> {
    limits.iter().map(|limit| limit.used_fraction.clamp(0., 1.)).reduce(f32::max)
}

/// A share as the usage surfaces print it: `18%`.
fn percent(fraction: f32) -> String {
    format!("{}%", (fraction.clamp(0., 1.) * 100.).round() as u32)
}

/// The ring's popover, the prototype's usage float: the float's heading
/// (`menu::section`) naming the plan where the provider did, then each
/// reported window (`.urow`) — its name and the share used in `TEXT_3`,
/// its meter (`components::paced_meter`) in `usage_bar_ink`, and when it resets
/// (`Resets Tue 3:30 pm`) in 11px `TEXT_3`, all inside the float's
/// `USAGE_POP_W` column, wider where an account's name needs it, then
/// `accounts`, a Thread's Account section
/// (`account_section`), where it has one.
pub fn plan_usage_card(
    limits: &RateLimits,
    plan: Option<SharedString>,
    now: SystemTime,
    accounts: Option<Div>,
) -> Div {
    let window = |limit: &RateLimitWindow| {
        let name = limit.window.name();
        let mark = SharedString::from(format!("plan-usage-pace-{name}"));
        let used = limit.used_fraction.clamp(0., 1.);
        let reading = percent(used);
        let selector = format!("plan-usage-{}", reading.trim_end_matches('%'));
        div()
            .flex()
            .flex_col()
            .gap(px(theme::S2))
            .px(px(theme::S4))
            .py(px(theme::S2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::S4))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(components::tabular(
                        div()
                            .debug_selector(move || selector.clone())
                            .flex_shrink_0()
                            .text_color(rgb(theme::TEXT_3))
                            .child(reading),
                    )),
            )
            .child(
                components::paced_meter(mark, used, usage_bar_ink(used), limit.pace(now), theme::FLOAT)
                    .mt(px(theme::S3)),
            )
            .children(reset_label(limit, now).map(|reset| {
                div()
                    .text_size(px(theme::T_XS))
                    .line_height(px(theme::LH_SM))
                    .text_color(rgb(theme::TEXT_3))
                    .child(reset)
            }))
    };
    components::floating_surface()
        .debug_selector(|| "plan-usage-card".into())
        .text_size(px(theme::T_SM))
        .line_height(px(theme::LH_SM))
        .whitespace_nowrap()
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(px(theme::USAGE_POP_W))
                .pt(px(theme::S2))
                .px(px(theme::S2))
                .pb(px(theme::S3))
                .child(ferrite_ui::menu::section(
                    match plan {
                        Some(plan) => SharedString::from(format!("Plan usage limits \u{b7} {plan}")),
                        None => "Plan usage limits".into(),
                    },
                    None,
                    None,
                ))
                .children(limits.iter().map(window))
                .children(accounts),
        )
}

/// A Thread's Account section in its usage card, the menus' grammar
/// (`menu::item_row`): a rule, the `Account` heading, `Follow active` with
/// the active account's name quiet after it, a rule, then a row per
/// account, its weekly use at the right (`WARN` from `USAGE_TIGHT`). The
/// row the Thread runs by is ticked; `cursor` is the keyboard's row, lit.
/// `press(at)` is what a press on row `at` does (`AccountChoices::pick`).
pub fn account_section(
    choices: &AccountChoices,
    cursor: usize,
    press: impl Fn(usize) -> Box<dyn Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App)>,
) -> Div {
    use ferrite_ui::menu;
    let ticked = choices.ticked();
    let follow = MenuItem::new("Follow active");
    let follow = match choices.active.is_empty() {
        true => follow,
        false => follow.aside(choices.active.clone()),
    };
    let accounts = choices.accounts.iter().map(|choice| {
        let item = MenuItem::new(choice.name.clone());
        match choice.weekly {
            Some(used) => {
                let ink = if used >= theme::USAGE_TIGHT { WARN } else { theme::TEXT_3 };
                item.reading(percent(used), ink)
            }
            None => item,
        }
    });
    let row = |at: usize, item: MenuItem| {
        let selector = format!("account-row-{at}");
        let item = item.checked(at == ticked);
        menu::pressed_row(SharedString::from(selector.clone()), &item, at == cursor, false, press(at))
            .debug_selector(move || selector.clone())
    };
    div()
        .debug_selector(|| "plan-usage-accounts".into())
        .flex()
        .flex_col()
        .child(menu::rule())
        .child(menu::section("Account", None, None))
        .child(row(0, follow))
        .child(menu::rule())
        .children(accounts.enumerate().map(|(at, item)| row(at + 1, item)))
}

/// A usage ring, the prototype's `ring` icon in a `CONTEXT_RING` box
/// (`components::progress_ring`): `fraction` drawn round it from the top
/// in an icon button's ink (`TEXT_3`), `WARN` once the window runs tight
/// (`usage_bar_ink`). `fraction` is clamped.
/// A new reading sweeps the arc there over `motion::USAGE_ARC` and moves
/// the ink over `motion::USAGE_INK`, as Claude's `UsageRing` does; the
/// first draw lands (`motion::settle`).
#[derive(IntoElement)]
struct UsageRing {
    id: gpui::ElementId,
    fraction: f32,
}

impl RenderOnce for UsageRing {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        use ferrite_ui::motion;
        let target = self.fraction.clamp(0., 1.);
        let at = |part: &'static str| {
            gpui::ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), part.into())
        };
        let fraction = motion::settle(at("arc"), target, motion::USAGE_ARC, window, cx);
        let tight = (usage_bar_ink(target) == WARN) as u8 as f32;
        let tight = motion::settle(at("ink"), tight, motion::USAGE_INK, window, cx);
        let ink = motion::mix(rgb(theme::TEXT_3).into(), rgb(WARN).into(), tight);
        ferrite_ui::components::progress_ring(theme::CONTEXT_RING, fraction, ink)
    }
}

/// When a subscription window resets, as the popover reads it: `Resets
/// 3:30 pm` today, `Resets Tue 3:30 pm` later in the week.
pub fn reset_label(limit: &RateLimitWindow, now: SystemTime) -> Option<SharedString> {
    let at = now + limit.remaining(now)?;
    Some(format!("Resets {}", ferrite_core::clock::day_label(at, now)).into())
}

/// A token count as the Overview reads it: only as precise as it needs to
/// be — `640`, `1.5k`, `64k`, `109.9k`, `1.2M`, `3.4B`.
pub fn compact_count(count: u64) -> String {
    fn trimmed(value: f64) -> String {
        let text = format!("{value:.1}");
        text.strip_suffix(".0").unwrap_or(&text).to_owned()
    }
    match count {
        0..=999 => count.to_string(),
        1_000..=999_999 => format!("{}k", trimmed(count as f64 / 1_000.)),
        1_000_000..=999_999_999 => format!("{}M", trimmed(count as f64 / 1_000_000.)),
        _ => format!("{}B", trimmed(count as f64 / 1_000_000_000.)),
    }
}

/// Free space and deferred tools are reported beside the window's
/// contents but take none of it.
fn category_in_window(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    !name.contains("free") && !name.contains("deferred")
}

/// The window a context reading is a share of: the one the provider
/// reports; else, when the breakdown names its Free space, the sum of every
/// category that takes room — Claude's Free space is what the window has
/// left, so the window's contents and it add up to the window. A breakdown
/// without Free space leaves the window unknown: a guess is worse than none.
pub(super) fn context_window(
    reported: Option<u64>,
    categories: &[ferrite_core::ContextCategory],
) -> Option<u64> {
    let is_free = |name: &str| name.to_ascii_lowercase().contains("free");
    if let Some(window) = reported.filter(|window| *window > 0) {
        return Some(window);
    }
    if !categories.iter().any(|category| is_free(&category.name)) {
        return None;
    }
    let window = categories
        .iter()
        .filter(|category| is_free(&category.name) || category_in_window(&category.name))
        .map(|category| category.tokens)
        .sum();
    (window > 0).then_some(window)
}

/// The Overview's Context, the prototype's: `27% used · 109.9k / 400k` in
/// 12 `TEXT_3`, then a `meter` `METER_TOP` under it, its fill in
/// `context_ink`. A window the provider does not size reads its count
/// alone (`64k tokens`), over no meter. Counts are reported values, never
/// estimates.
pub fn context_reading(usage: ferrite_core::transcript::Usage, details: Option<&ContextDetails>) -> Div {
    let categories = details.map_or(&[][..], |details| details.categories.as_slice());
    let current = usage.total_tokens;
    let window = context_window(usage.context_window, categories);
    let words = match window {
        Some(window) => format!(
            "{} used \u{b7} {} / {}",
            percent(current as f32 / window as f32),
            compact_count(current),
            compact_count(window),
        ),
        None => format!("{} tokens", compact_count(current)),
    };
    div()
        .debug_selector(move || format!("context-usage-current-{current}"))
        .flex()
        .flex_col()
        .child(
            components::tabular(div())
                .debug_selector(move || match window {
                    Some(window) => format!("context-usage-maximum-{window}"),
                    None => "context-usage-maximum-unknown".into(),
                })
                .text_size(px(theme::T_SM))
                .line_height(px(theme::LH_SM))
                .text_color(rgb(TEXT_3))
                .child(words),
        )
        .children(window.map(|window| {
            let fraction = current as f32 / window as f32;
            let share = percent(fraction);
            components::meter(fraction, context_ink(fraction))
                .debug_selector(move || format!("context-usage-context-{}", share.trim_end_matches('%')))
                .mt(px(theme::METER_TOP))
        }))
}

/// A usage reading's ink: neutral `TEXT` until the window runs tight
/// (`USAGE_TIGHT`), then `WARN`. There is no `DANGER` step: a full
/// window stops nothing until the provider says so. Colour is state; a
/// context half full is not one.
pub fn usage_ink(fraction: f32) -> u32 {
    if fraction >= theme::USAGE_TIGHT {
        WARN
    } else {
        TEXT
    }
}

/// A plan window's bar: Claude's accent blue (`theme::TEXT_2`) until
/// the window runs tight (`USAGE_TIGHT`), then `WARN`.
fn usage_bar_ink(fraction: f32) -> u32 {
    if fraction >= theme::USAGE_TIGHT {
        WARN
    } else {
        theme::TEXT_2
    }
}

/// The context meter's fill: `TEXT_2` while the window has room, `WARN`
/// from `CTX_METER_WARN`, `DANGER` from `CTX_METER_FULL`.
pub fn context_ink(fraction: f32) -> u32 {
    if fraction >= theme::CTX_METER_FULL {
        DANGER
    } else if fraction >= theme::CTX_METER_WARN {
        WARN
    } else {
        theme::TEXT_2
    }
}

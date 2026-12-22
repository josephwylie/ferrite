//! Usage: every account's allowance windows on one page, in the board's
//! place (as the PRs are). An account is listed as Settings › Accounts
//! lists it (`accounts::usages`), so one that several linked computers hold
//! is one row, read by whichever read it last. Each window is a line: its
//! name, its meter with the pace mark, the share used and when it resets.

use std::time::{Duration, SystemTime};

use ferrite_core::RateLimitWindow;
use ferrite_core::provider::Provider;
use ferrite_ui::components::{Tip as _, ghost_button, paced_meter, tabular};
use ferrite_ui::source::Source;
use ferrite_ui::theme::*;
use gpui::component::button::Button;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, EventEmitter, FocusHandle, Pixels, ScrollHandle, SharedString, Task,
    TextStyle, Window, actions, div, px, rgb,
};

use crate::accounts::{AccountUsage, AccountsInputs, Key, percent, read_ago, tight, usages};

actions!(usage, [Back]);

/// The key context the page holds focus under.
const KEY_CONTEXT: &str = "Usage";
/// An account's name takes the sidebar's width and its windows the
/// transcript's, down to a docked Thread's; under that they stand below it.
const ACCOUNT_W: f32 = SIDEBAR_W;
const WINDOWS_W: f32 = TX_W;
const WINDOWS_MIN_W: f32 = DOCK_THREAD_MIN_W;
/// The least a window's meter gives way to its name; its share and reset
/// time.
const METER_MIN_W: f32 = MODEL_PICKER_RAIL_W;
const SHARE_W: f32 = AGE_W + S4;
const RESET_W: f32 = MODEL_PICKER_RAIL_W;
/// How often the reset times and pace marks are drawn again.
const REDRAW_EVERY: Duration = Duration::from_secs(60);

pub struct UsageView {
    inputs: Source<AccountsInputs, ()>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _redraw: Task<()>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsageEvent {
    /// Esc: the board comes back.
    Leave,
    /// Show the account in Settings, where it is signed in again.
    SignIn(Key),
}

impl EventEmitter<UsageEvent> for UsageView {}

impl UsageView {
    pub fn new(inputs: Source<AccountsInputs, ()>, cx: &mut Context<Self>) -> Self {
        let redraw = cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(REDRAW_EVERY).await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        Self {
            inputs,
            // A stop itself, so Tab goes on from it to the page's own.
            focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            _redraw: redraw,
        }
    }

    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }
}

impl Render for UsageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = ferrite_core::clock::system_time();
        let accounts = self
            .inputs
            .read(&(), cx)
            .map(|inputs| usages(&inputs, now))
            .unwrap_or_default();
        let names_w = names_width(&accounts, window);
        div()
            .id("usage-page")
            .debug_selector(|| "usage-page".into())
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|_, _: &Back, _, cx| cx.emit(UsageEvent::Leave)))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .font_family(FONT_UI)
            .text_size(px(T_SM))
            .line_height(px(LH_LG))
            .child(
                div()
                    .w_full()
                    .max_w(px(S6 + ACCOUNT_W + S6 + WINDOWS_W + S6))
                    .mx_auto()
                    .px(px(S6))
                    .pt(px(S4))
                    .pb(px(S7))
                    .flex()
                    .flex_col()
                    .gap(px(S6))
                    .children(
                        Provider::ALL
                            .into_iter()
                            .filter_map(|provider| section(provider, &accounts, names_w, now, cx)),
                    ),
            )
    }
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
/// the page is narrow.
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
    let windows: Vec<AnyElement> = if usage.limits.is_empty() {
        let word = if usage.reading {
            Some("Reading\u{2026}")
        } else if usage.expired {
            None
        } else {
            Some("Not reported")
        };
        vec![match word {
            Some(word) => div().text_color(rgb(TEXT_3)).child(word).into_any_element(),
            None => sign_in(&id, usage.key.clone(), cx).into_any_element(),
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
                .items_start()
                .gap(px(S4))
                .child(name)
                .children(
                    usage
                        .plan
                        .clone()
                        .map(|plan| div().flex_shrink_0().text_color(rgb(TEXT_3)).child(plan)),
                ),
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
    use std::time::UNIX_EPOCH;

    use ferrite_core::account::{Account, AccountLabel};
    use ferrite_core::{LimitWindow, MachineId, RateLimits};
    use ferrite_ui::testing::{click, mount, record, shows};
    use gpui::{Bounds, Modifiers, TestAppContext, VisualTestContext, point, size};

    use crate::accounts::{MachineFacts, SignIn};

    const DAY: u64 = 86_400;

    fn now_s() -> u64 {
        ferrite_core::clock::system_time()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    /// A reading of `window` taken `ago` seconds ago, resetting `left`
    /// seconds from now.
    fn read(window: LimitWindow, used: f32, left: u64, ago: u64) -> RateLimitWindow {
        RateLimitWindow {
            saved_at: Some(now_s() - ago),
            ..RateLimitWindow::new(window, used, Some(now_s() + left))
        }
    }

    /// A computer whose Claude sign-in is `me@home.example` with `limits`,
    /// Codex signed in and unread, and the rest signed out.
    fn machine(name: &str, limits: RateLimits) -> MachineFacts {
        let label = AccountLabel {
            name: Some("me@home.example".into()),
            plan: Some("Max".into()),
        };
        MachineFacts {
            key: MachineId::mint(),
            name: name.to_string().into(),
            here: name == "here",
            reachable: true,
            held: Vec::new(),
            accounts: vec![(Provider::Claude, Account::Cli, label, limits)],
            reading: Vec::new(),
            sign_ins: vec![
                (Provider::Claude, SignIn::SignedIn),
                (Provider::Codex, SignIn::SignedIn),
                (Provider::Grok, SignIn::SignedOut),
                (Provider::Gemini, SignIn::SignedOut),
            ],
            failure: None,
        }
    }

    fn open(
        machines: Vec<MachineFacts>,
        cx: &mut TestAppContext,
    ) -> (gpui::Entity<UsageView>, &mut VisualTestContext) {
        let inputs = AccountsInputs {
            machines,
            ..Default::default()
        };
        let kept = cx.new(|_| inputs);
        let (view, cx) = mount(cx, move |_, cx| {
            // The test's inputs live as long as the view that reads them.
            let source = Source::of(&kept, |kept: &AccountsInputs, _: &(), _| Some(kept.clone()));
            cx.on_release(move |_, _| drop(kept)).detach();
            UsageView::new(source, cx)
        });
        cx.simulate_resize(size(px(1100.), px(700.)));
        cx.run_until_parked();
        (view, cx)
    }

    fn text(cx: &mut VisualTestContext, selector: &str) -> String {
        cx.update(|window, _| window.debug_text(selector))
            .unwrap_or_default()
            .join(" ")
    }

    fn bounds(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
        cx.update(|window, _| window.debug_bounds(selector))
            .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
    }

    /// Each account has a line for every window its provider reports, a
    /// model's own week among them, with its share and its reset.
    #[gpui::test]
    fn every_window_of_every_account_is_a_line(cx: &mut TestAppContext) {
        let limits = RateLimits::from([
            read(LimitWindow::weekly(), 0.41, 3 * DAY, 60),
            read(LimitWindow::weekly().of("Opus"), 0.86, 3 * DAY, 60),
        ]);
        let (_view, cx) = open(vec![machine("here", limits)], cx);
        let row = text(cx, "usage-claude-0");
        assert!(
            row.contains("me@home.example") && row.contains("Max"),
            "{row}"
        );
        assert!(text(cx, "usage-claude-0-weekly").contains("41%"));
        let opus = text(cx, "usage-claude-0-weekly \u{b7} opus");
        assert!(
            opus.contains("Weekly \u{b7} Opus") && opus.contains("86%"),
            "{opus}"
        );
        assert!(shows(cx, "usage-claude-0-weekly-resets"));
        assert!(text(cx, "usage-codex-0").contains("Not reported"));
        assert!(!shows(cx, "usage-grok-0"), "signed out, never read: no row");
    }

    /// An account with no reading since its sign-in expired says what to do,
    /// and a press or the keyboard asks for where.
    #[gpui::test]
    fn an_expired_sign_in_says_to_sign_in_again(cx: &mut TestAppContext) {
        let mut here = machine("here", RateLimits::default());
        here.sign_ins[1].1 = SignIn::Expired;
        let (view, cx) = open(vec![here], cx);
        assert!(text(cx, "usage-claude-0").contains("Not reported"));
        assert_eq!(text(cx, "usage-codex-0-sign-in"), "Sign in again");
        let heard = record(cx, &view, |event: &UsageEvent| event.clone());
        click(cx, "usage-codex-0-sign-in");
        cx.update(|window, cx| {
            window.focus(&view.read(cx).focus().clone(), cx);
            window.focus_next(cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        let sign_in = UsageEvent::SignIn(Key::Cli(Provider::Codex, None));
        assert_eq!(heard.take(), [sign_in.clone(), sign_in]);
    }

    /// The pace mark stands at the share of the window already gone, and a
    /// window that says no reset has none.
    #[gpui::test]
    fn the_pace_mark_stands_where_even_spending_would(cx: &mut TestAppContext) {
        let limits = RateLimits::from([
            RateLimitWindow::new(LimitWindow::five_hour(), 0.5, None),
            read(LimitWindow::weekly(), 0.1, 7 * DAY / 4, 60),
        ]);
        let (_view, cx) = open(vec![machine("here", limits)], cx);
        assert!(!shows(cx, "usage-claude-0-5-hour-pace"));
        let meter = bounds(cx, "usage-claude-0-weekly-meter");
        let mark = bounds(cx, "usage-claude-0-weekly-pace").center().x;
        let share = (mark - meter.left()) / meter.size.width;
        assert!((share - 0.75).abs() < 0.01, "{share}");
    }

    /// The longest name on the page is drawn whole and every meter starts
    /// at one edge; a name gives way only to a meter at its least, and is
    /// then whole under the pointer.
    #[gpui::test]
    fn a_window_name_is_cut_only_when_the_meter_is_at_its_least(cx: &mut TestAppContext) {
        let group = "Claude and GPT and every other model there is";
        let limits = RateLimits::from([
            read(LimitWindow::weekly(), 0.41, 3 * DAY, 60),
            read(LimitWindow::weekly().of(group), 0.86, 3 * DAY, 60),
        ]);
        let (_view, cx) = open(vec![machine("here", limits)], cx);
        let long = format!("usage-claude-0-weekly \u{b7} {}", group.to_lowercase());
        let whole = cx.update(|window, _| {
            let name = LimitWindow::weekly().of(group).name();
            let style = gpui::TextStyle {
                font_family: FONT_UI.into(),
                ..window.text_style()
            };
            let run = style.to_run(name.len());
            let text = window.text_system();
            text.shape_line(name.into(), px(T_SM), &[run], None).width
        });
        assert!(bounds(cx, &format!("{long}-name")).size.width >= whole);
        assert_eq!(
            bounds(cx, &format!("{long}-meter")).left(),
            bounds(cx, "usage-claude-0-weekly-meter").left()
        );

        cx.simulate_resize(size(px(520.), px(700.)));
        cx.run_until_parked();
        let name = bounds(cx, &format!("{long}-name"));
        assert!(name.size.width < whole);
        let meter = bounds(cx, &format!("{long}-meter"));
        assert_eq!(meter.size.width, px(METER_MIN_W));
        cx.simulate_mouse_move(name.center(), None, Modifiers::none());
        cx.simulate_mouse_move(
            name.center() + point(px(1.), px(0.)),
            None,
            Modifiers::none(),
        );
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(text(cx, "tooltip").contains(group));
    }

    /// The mark says its share under the pointer, and the reset time its
    /// date and what is left.
    #[gpui::test]
    fn the_mark_and_the_reset_say_more_under_the_pointer(cx: &mut TestAppContext) {
        let limits = RateLimits::from([read(LimitWindow::weekly(), 0.1, 7 * DAY / 4, 60)]);
        let (_view, cx) = open(vec![machine("here", limits)], cx);
        for (part, said) in [("pace", "Even spend 75%"), ("resets", "1d 18h left")] {
            let at = bounds(cx, &format!("usage-claude-0-weekly-{part}")).center();
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.simulate_mouse_move(at + point(px(1.), px(0.)), None, Modifiers::none());
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            let tooltip = text(cx, "tooltip");
            assert!(tooltip.contains(said), "{tooltip}");
        }
    }

    /// An account two computers hold is one row, on its newest reading.
    #[gpui::test]
    fn an_account_on_two_computers_is_one_row(cx: &mut TestAppContext) {
        let weekly = |used, ago| RateLimits::from([read(LimitWindow::weekly(), used, DAY, ago)]);
        let (_view, cx) = open(
            vec![
                machine("here", weekly(0.2, 900)),
                machine("box", weekly(0.6, 30)),
            ],
            cx,
        );
        assert!(text(cx, "usage-claude-0-weekly").contains("60%"));
        assert!(!shows(cx, "usage-claude-1"));
    }

    /// On a narrow page the windows stand under the account's name.
    #[gpui::test]
    fn a_narrow_page_puts_the_windows_under_the_name(cx: &mut TestAppContext) {
        let limits = RateLimits::from([read(LimitWindow::weekly(), 0.41, 3 * DAY, 60)]);
        let (_view, cx) = open(vec![machine("here", limits)], cx);
        let wide = (
            bounds(cx, "usage-claude-0"),
            bounds(cx, "usage-claude-0-weekly"),
        );
        assert!(wide.1.left() > wide.0.left() + px(ACCOUNT_W));
        cx.simulate_resize(size(px(520.), px(700.)));
        cx.run_until_parked();
        let narrow = (
            bounds(cx, "usage-claude-0"),
            bounds(cx, "usage-claude-0-weekly"),
        );
        assert_eq!(narrow.1.left(), narrow.0.left());
        assert!(narrow.1.top() > narrow.0.top() + px(LH_LG));
    }

    #[gpui::test]
    fn back_asks_for_the_board(cx: &mut TestAppContext) {
        let (view, cx) = open(Vec::new(), cx);
        let heard = record(cx, &view, |event: &UsageEvent| event.clone());
        let focus = view.read_with(cx, |view, _| view.focus().clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.dispatch_action(Back);
        assert_eq!(heard.take().len(), 1);
    }

    #[test]
    fn a_reset_says_its_date_and_what_is_left() {
        let at = ferrite_core::clock::parse_stamp("2026-12-24T09:00:00Z").unwrap();
        let left = |secs| reset_fact(at, Duration::from_secs(secs));
        assert!(left(DAY + 20 * 3_600).ends_with("December 2026 \u{b7} 1d 20h left"));
        assert!(left(3 * 3_600 + 5 * 60).ends_with("3h 5m left"));
        assert!(left(90).ends_with("2m left"));
    }
}

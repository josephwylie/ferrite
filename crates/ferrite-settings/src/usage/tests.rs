use super::limits::{ACCOUNT_W, METER_MIN_W};
use super::*;
use std::time::UNIX_EPOCH;

use ferrite_core::account::{Account, AccountLabel};
use ferrite_core::provider::Provider;
use ferrite_core::usage_history::{Kind, Speed, Spent, Tokens};
use ferrite_core::{LimitWindow, MachineId, RateLimitWindow, RateLimits};
use ferrite_ui::testing::{click, mount, record, shows};
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point, size};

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

/// What an account had left before its sign-in expired stays, every line
/// where it was, with the way to sign in under its name; a reading by
/// another computer whose sign-in works needs none.
#[gpui::test]
fn an_expired_sign_in_with_old_readings_says_so_too(cx: &mut TestAppContext) {
    let limits = || RateLimits::from([read(LimitWindow::weekly(), 0.41, 3 * DAY, 60)]);
    let mut here = machine("here", limits());
    let (_view, cx) = open(vec![here.clone()], cx);
    let line = bounds(cx, "usage-claude-0-weekly");
    here.sign_ins[0].1 = SignIn::Expired;
    let (_view, cx) = open(vec![here.clone()], cx);
    assert_eq!(text(cx, "usage-claude-0-sign-in"), "Sign in again");
    assert_eq!(bounds(cx, "usage-claude-0-weekly"), line);
    let under = |cx: &mut VisualTestContext| {
        let (name, sign_in) = (
            bounds(cx, "usage-claude-0"),
            bounds(cx, "usage-claude-0-sign-in"),
        );
        assert_eq!(sign_in.left(), name.left());
        assert!(sign_in.top() > name.top() + px(LH_LG));
        sign_in
    };
    under(cx);
    cx.simulate_resize(size(px(520.), px(700.)));
    cx.run_until_parked();
    assert!(under(cx).bottom() <= bounds(cx, "usage-claude-0-weekly").top());

    let (_view, cx) = open(vec![here, machine("box", limits())], cx);
    assert!(!shows(cx, "usage-claude-0-sign-in"));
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
    assert_eq!(heard.take(), [UsageEvent::Leave]);
}

/// `output` tokens of `model`, spent `ago` seconds ago.
fn spent(model: &str, output: u64, ago: u64) -> Spent {
    let provider = if model.starts_with("gpt") {
        Provider::Codex
    } else {
        Provider::Claude
    };
    Spent {
        at: (now_s() - ago) as i64,
        kind: Kind {
            provider,
            model: model.into(),
            speed: Speed::Standard,
            long: false,
        },
        tokens: Tokens {
            output,
            ..Tokens::default()
        },
    }
}

/// Each computer answers what it is given; one named again is the same one.
fn tell(
    cx: &mut VisualTestContext,
    view: &gpui::Entity<UsageView>,
    said: Vec<(&'static str, Result<UsageHistory, &'static str>)>,
) {
    view.update(cx, |view, cx| {
        let known = |name: &str| {
            let count = view.counts.iter().find(|count| count.name == name);
            count.map_or_else(MachineId::mint, |count| count.machine)
        };
        let machines: Vec<_> = said
            .iter()
            .map(|(name, _)| (known(name), (*name).into()))
            .collect();
        let mut said = said.into_iter();
        view.ask(machines, |_| {
            let (answer, asked) = std::sync::mpsc::channel();
            let (_, said) = said.next().expect("an answer for each");
            answer.send(said.map_err(std::io::Error::other)).unwrap();
            Ask::of(asked)
        });
        view.poll(cx);
    });
    cx.run_until_parked();
}

/// The page with `spent` counted and `unread` files left, on Cost.
fn counted(
    spent: Vec<Spent>,
    unread: usize,
    cx: &mut TestAppContext,
) -> (gpui::Entity<UsageView>, &mut VisualTestContext) {
    let count = UsageHistory {
        spent,
        unread,
        ..UsageHistory::default()
    };
    let (view, cx) = open(Vec::new(), cx);
    tell(cx, &view, vec![("this computer", Ok(count))]);
    view.update(cx, |view, cx| view.show(Shown::Cost, cx));
    cx.run_until_parked();
    (view, cx)
}

/// What it cost is what the API charges for the tokens; a model no price
/// is known for shows its tokens and no cost, and the total says so.
#[gpui::test]
fn a_model_without_a_price_shows_its_tokens_and_no_cost(cx: &mut TestAppContext) {
    let (_view, cx) = counted(
        vec![
            spent("claude-opus-5-6", 1_500_000, 60),
            spent("unlisted", 700_000, 60),
        ],
        0,
        cx,
    );
    let stats = text(cx, "usage-stats");
    assert!(
        stats.contains("API-price estimate") && stats.contains("$30.00"),
        "{stats}"
    );
    assert!(!shows(cx, "usage-reading"));
    assert!(stats.contains("No known price 700k"), "{stats}");
    let opus = text(cx, "usage-model-claude-opus-5-6");
    assert!(
        opus.contains("Opus 5.6") && opus.contains("100%") && opus.contains("1.5M $30.00"),
        "{opus}"
    );
    let unlisted = text(cx, "usage-model-unlisted");
    assert!(
        unlisted.contains("\u{2013} 700k \u{2013}") && !unlisted.contains('$'),
        "{unlisted}"
    );
}

/// A count that is told while its files are looked at is asked for again at
/// once, and one that is whole a minute later.
#[gpui::test]
fn a_page_asks_again_as_the_count_says(cx: &mut TestAppContext) {
    let (view, cx) = counted(vec![spent("claude-opus-5-6", 1_000_000, 60)], 0, cx);
    let heard = record(cx, &view, |event: &UsageEvent| event.clone());
    let mut asks_after = |reading, wait| {
        let count = UsageHistory {
            reading,
            ..UsageHistory::default()
        };
        tell(cx, &view, vec![("this computer", Ok(count))]);
        cx.executor().advance_clock(wait - Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(heard.take(), []);
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(heard.take(), [UsageEvent::Count]);
    };
    asks_after(true, ASK_WHILE_READING_EVERY);
    asks_after(false, REDRAW_EVERY);
}

/// Limits shows no count, so once it has one it asks for no more; Cost asks
/// as it opens.
#[gpui::test]
fn limits_asks_for_no_more_than_the_first_count(cx: &mut TestAppContext) {
    let (view, cx) = counted(vec![spent("claude-opus-5-6", 1_000_000, 60)], 0, cx);
    view.update(cx, |view, cx| view.show(Shown::Limits, cx));
    let heard = record(cx, &view, |event: &UsageEvent| event.clone());
    cx.executor().advance_clock(3 * REDRAW_EVERY);
    cx.run_until_parked();
    assert_eq!(heard.take(), []);
    view.update(cx, |view, cx| view.show(Shown::Cost, cx));
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert_eq!(heard.take(), [UsageEvent::Count]);
}

/// Every linked computer's spending is in the total, one that two Servers
/// count once, and one that gave no answer is named.
#[gpui::test]
fn every_computer_is_in_the_total_once(cx: &mut TestAppContext) {
    let count = |origin| UsageHistory {
        spent: vec![spent("claude-opus-5-6", 1_000_000, 60)],
        origin,
        ..UsageHistory::default()
    };
    let (view, cx) = counted(Vec::new(), 0, cx);
    tell(
        cx,
        &view,
        vec![
            ("this computer", Ok(count(1))),
            ("again", Ok(count(1))),
            ("box", Ok(count(2))),
            ("mini", Err("no route to host")),
        ],
    );
    assert_eq!(text(cx, "usage-total"), "$40.00");
    assert_eq!(text(cx, "usage-missing"), "Without mini");
    tell(
        cx,
        &view,
        vec![
            ("this computer", Ok(count(1))),
            ("box", Err("no route to host")),
        ],
    );
    assert_eq!(
        text(cx, "usage-total"),
        "$40.00",
        "what it last said stands"
    );
    assert!(!shows(cx, "usage-missing"));
    tell(cx, &view, vec![("this computer", Ok(count(1)))]);
    assert_eq!(
        text(cx, "usage-total"),
        "$20.00",
        "one unlinked is left out"
    );
}

/// A page with nothing without a price says nothing of it.
#[gpui::test]
fn a_page_priced_whole_does_not_speak_of_prices(cx: &mut TestAppContext) {
    let (_view, cx) = counted(vec![spent("claude-opus-5-6", 1_000_000, 60)], 0, cx);
    assert!(!text(cx, "usage-stats").contains("No known price"));
}

/// A model's name is cut to its line, which holds the tail of a `p`.
#[gpui::test]
fn a_models_name_keeps_its_tails(cx: &mut TestAppContext) {
    let (_view, cx) = counted(vec![spent("claude-opus-5-6", 1_000_000, 60)], 0, cx);
    let name = bounds(cx, "usage-model-claude-opus-5-6-name");
    assert_eq!(name.size.height, px(LH_SM));
}

/// The amounts beside the bars stay in the page's column, however large.
#[gpui::test]
fn a_large_amount_beside_the_bars_stays_in_the_column(cx: &mut TestAppContext) {
    for output in [
        4_000_000_000,
        40_000_000_000,
        60_000_000_000,
        4_000_000_000_000,
    ] {
        let (_view, cx) = counted(vec![spent("claude-opus-5-6", output, 60)], 0, cx);
        let chart = bounds(cx, "usage-chart");
        for line in 0..3 {
            let amount = bounds(cx, &format!("usage-axis-{line}"));
            assert!(amount.left() >= chart.left(), "{output}: {amount:?}");
        }
    }
}

/// A model that is not the CLI's vendor's wears the self-hosted mark and the
/// id its server gives it; the vendor's own keeps the vendor's.
#[gpui::test]
fn a_self_hosted_model_is_not_called_its_clis(cx: &mut TestAppContext) {
    let (_view, cx) = counted(vec![spent("claude-opus-5-6", 1_000_000, 60)], 0, cx);
    assert!(!shows(cx, "self-hosted-mark"));
    let (_view, cx) = counted(vec![spent("Qwen4-35b-iq4_xs", 1_000_000, 60)], 0, cx);
    assert!(text(cx, "usage-model-Qwen4-35b-iq4_xs").contains("Qwen4-35b-iq4_xs"));
    assert!(shows(cx, "self-hosted-mark"));
}

/// A model's row opens to its types of tokens and shuts again.
#[gpui::test]
fn a_models_row_tells_its_types(cx: &mut TestAppContext) {
    let (_view, cx) = counted(vec![spent("claude-opus-5-6", 1_000_000, 60)], 0, cx);
    click(cx, "usage-model-claude-opus-5-6");
    let detail = text(cx, "usage-model-detail");
    assert!(
        detail.contains("Uncached input \u{2013} \u{2013}") && detail.contains("Output 1M $20.00"),
        "{detail}"
    );
    click(cx, "usage-model-claude-opus-5-6");
    assert!(!shows(cx, "usage-model-detail"));
}

/// An hour or a day with nothing reads as a dash, in tokens as in dollars.
#[gpui::test]
fn an_empty_day_reads_as_a_dash(cx: &mut TestAppContext) {
    let (view, cx) = counted(vec![spent("gpt-6.3-astra", 1_000_000, 60)], 3, cx);
    assert!(text(cx, "usage-reading").contains("3 files"));
    click(cx, "usage-by-day");
    for shown in [Shown::Cost, Shown::Tokens] {
        view.update(cx, |view, cx| view.show(shown, cx));
        cx.run_until_parked();
        let dashes = "\u{2013} \u{2013} \u{2013} \u{2013}";
        assert!(text(cx, "usage-time-1").ends_with(dashes));
        assert!(!text(cx, "usage-time-0").ends_with(dashes));
    }
}

/// The table's tabs stand with their words over the first column's.
#[gpui::test]
fn the_tables_tabs_line_up_with_its_first_column(cx: &mut TestAppContext) {
    let (_view, cx) = counted(vec![spent("claude-opus-5-6", 1_000_000, 60)], 0, cx);
    let tab = bounds(cx, "usage-by-model").left() + px(S4);
    assert_eq!(tab, bounds(cx, "usage-table").left());
}

#[gpui::test]
fn a_page_with_nothing_counted_says_so(cx: &mut TestAppContext) {
    let (_view, cx) = counted(Vec::new(), 0, cx);
    assert!(text(cx, "usage-nothing").contains("No history"));
}

/// Before the first file is counted the page is still reading, and has no
/// totals of nothing.
#[gpui::test]
fn a_page_still_reading_shows_no_totals(cx: &mut TestAppContext) {
    let (_view, cx) = counted(Vec::new(), 1, cx);
    assert!(text(cx, "usage-nothing").contains("Reading"));
    assert!(!shows(cx, "usage-stats"));
}

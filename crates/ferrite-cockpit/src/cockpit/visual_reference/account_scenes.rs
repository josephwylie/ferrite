//! Settings › Accounts (`ferrite_settings::accounts`) at 1920 × 1080: the
//! page with many accounts on four computers, and with one account only.
//! The window is real; what the page reads is a fixture handed to its
//! `Source`, as no scene runs four Servers that hold accounts. Seeded like
//! the rest: nothing of the operator's.

use ferrite_core::account::{Account, AccountId, AccountLabel, AccountSet, Held, Record};
use ferrite_core::protocol::{WireHeldAccount, WireHeldStatus, WireRateLimits, WireRateWindow};
use ferrite_core::provider::Provider;
use ferrite_core::MachineId;
use ferrite_settings::accounts::{AccountsInputs, MachineFacts, SignIn};
use ferrite_ui::frame::settings::PageKey;
use ferrite_ui::source::Source;

use super::{Scene, Setup};

/// Every state this module draws.
pub(super) const STATES: &[&str] = &["settings-accounts", "settings-accounts-one"];

pub(super) fn handles(state: &str) -> bool {
    STATES.contains(&state)
}

/// The account the many-accounts page shows.
const SHOWN: &str = "studio@work.example";

pub(super) fn build(state: &str) -> (Scene, Setup) {
    let inputs = match state {
        "settings-accounts-one" => one(),
        _ => many(),
    };
    let setup: Setup = Box::new(move |view, window, cx| {
        view.toggle_settings(cx);
        let Some(settings) = view.settings_sheet(cx) else {
            return;
        };
        settings.update(cx, |settings, cx| settings.show(PageKey::Accounts, cx));
        let page = settings.read(cx).accounts().clone();
        let source = Source::of(&cx.entity(), move |_, _: &(), _| Some(inputs.clone()));
        page.update(cx, |page, cx| page.read_from(source, cx));
        // The shown account selected, once the page reads the fixture.
        window.defer(cx, move |window, cx| {
            let drawn = page.update(cx, |page, cx| page.page(cx));
            let select = drawn
                .groups
                .into_iter()
                .flat_map(|group| group.rows)
                .find(|row| row.name.as_ref() == SHOWN)
                .map(|row| row.select);
            if let Some(select) = select {
                select(window, cx);
            }
        });
    });
    (Scene::new("settings-accounts"), setup)
}

fn now_s() -> u64 {
    ferrite_core::clock::system_time()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn held(id: &str, made_days_ago: i64) -> Record {
    let made_ms = (now_s() as i64 - made_days_ago * 86_400) * 1000;
    Record {
        id: AccountId::new(id),
        changed_ms: made_ms,
        held: Some(Held {
            provider: Provider::Claude,
            label: AccountLabel::default(),
            made_ms,
        }),
    }
}

/// `id` held on a machine, its token `expires_in` days off.
fn holding(id: &str, expires_in: i64, status: WireHeldStatus) -> WireHeldAccount {
    WireHeldAccount {
        id: AccountId::new(id),
        provider: Provider::Claude,
        label: AccountLabel::default(),
        made_ms: 0,
        expires_ms: (now_s() as i64 + expires_in * 86_400) * 1000,
        status,
        changed_ms: None,
    }
}

/// A reading of `used`, resetting `resets_in` seconds from now, read
/// `read_ago` seconds ago.
fn window(used: f32, resets_in: u64, read_ago: u64) -> Option<WireRateWindow> {
    Some(WireRateWindow {
        used_fraction: used,
        resets_at: Some(now_s() + resets_in),
        saved_at: Some(now_s() - read_ago),
    })
}

fn named(name: &str, plan: &str) -> AccountLabel {
    AccountLabel {
        name: Some(name.to_string()),
        plan: Some(plan.to_string()),
    }
}

fn machine(name: &str, here: bool) -> MachineFacts {
    MachineFacts {
        key: MachineId::mint(),
        name: name.to_string().into(),
        here,
        reachable: true,
        held: Vec::new(),
        accounts: Vec::new(),
        sign_ins: Provider::ALL.map(|provider| (provider, SignIn::SignedIn)).to_vec(),
        failure: None,
    }
}

/// Three Claude accounts, one active, one past 80% of its week, one with
/// no name or reading yet; Codex signed in on two computers and out on a
/// third; Grok and Gemini; four computers, one token expiring on one and
/// one computer not reachable.
fn many() -> AccountsInputs {
    let mut set = AccountSet::default();
    set.apply(held("a1-work", 200));
    set.apply(held("b2-studio", 120));
    set.apply(held("c3-new", 0));
    set.activate(Provider::Claude, Account::Held(AccountId::new("a1-work")), 1);
    let all_held = |studio: (i64, WireHeldStatus)| {
        vec![
            holding("a1-work", 165, WireHeldStatus::Active),
            holding("b2-studio", studio.0, studio.1),
            holding("c3-new", 365, WireHeldStatus::Active),
        ]
    };
    let work = Account::Held(AccountId::new("a1-work"));
    let studio = Account::Held(AccountId::new("b2-studio"));
    let mut here = machine("This computer", true);
    here.held = all_held((245, WireHeldStatus::Active));
    here.accounts = vec![
        (
            Provider::Claude,
            work,
            named("joseph@work.example", "Max 20x"),
            WireRateLimits {
                five_hour: window(0.22, 2 * 3_600, 120),
                weekly: window(0.41, 4 * 86_400, 120),
            },
        ),
        (
            Provider::Claude,
            studio,
            named(SHOWN, "Max 5x"),
            WireRateLimits {
                five_hour: window(0.08, 3 * 3_600, 3_700),
                weekly: window(0.93, 2 * 86_400, 3_700),
            },
        ),
        (
            Provider::Codex,
            Account::Cli,
            AccountLabel::default(),
            WireRateLimits {
                five_hour: window(0.35, 3_600, 600),
                weekly: window(0.62, 5 * 86_400, 600),
            },
        ),
        (
            Provider::Gemini,
            Account::Cli,
            AccountLabel::default(),
            WireRateLimits {
                five_hour: None,
                weekly: window(0.12, 6 * 86_400, 900),
            },
        ),
    ];
    let mut studio_mac = machine("mac-studio", false);
    studio_mac.held = all_held((245, WireHeldStatus::Active));
    let mut vps = machine("vps-syd", false);
    vps.held = all_held((9, WireHeldStatus::Expiring));
    vps.sign_ins = vec![
        (Provider::Claude, SignIn::SignedIn),
        (Provider::Codex, SignIn::SignedOut),
        (Provider::Grok, SignIn::Unknown),
        (Provider::Gemini, SignIn::SignedIn),
    ];
    let mut bench = machine("win-bench", false);
    bench.reachable = false;
    AccountsInputs {
        set,
        machines: vec![here, studio_mac, vps, bench],
    }
}

/// One Claude account, active, on this computer alone.
fn one() -> AccountsInputs {
    let mut set = AccountSet::default();
    set.apply(held("a1-work", 30));
    let work = Account::Held(AccountId::new("a1-work"));
    set.activate(Provider::Claude, work.clone(), 1);
    let mut here = machine("This computer", true);
    here.held = vec![holding("a1-work", 335, WireHeldStatus::Active)];
    here.accounts = vec![(
        Provider::Claude,
        work,
        named("joseph@work.example", "Max 20x"),
        WireRateLimits {
            five_hour: window(0.18, 4 * 3_600, 300),
            weekly: window(0.36, 3 * 86_400, 300),
        },
    )];
    AccountsInputs {
        set,
        machines: vec![here],
    }
}

//! Settings › Accounts (`ferrite_settings::accounts`) at 1920 × 1080: the
//! page with many accounts on four computers, and with one account only,
//! and the sheet its + puts up for Claude, asking the new account's name.
//! Then a Thread's plan-usage card with its Account section: a Claude
//! Thread pinned to its second of three accounts, the same Thread
//! following the active one, a Codex Thread, which has no choice, and a
//! new chat's draft pinned before its first send; and the Usage page.
//! Then the self-hosted servers: the page with two, `gpu` shown, added on
//! this computer; `gpu` added on mac-studio, which hosts it with two slots,
//! a start and a stop command; the sheet its + puts up refusing a context
//! window that is no number; the sheet its Edit puts up, filled in; the
//! model picker on its Self-hosted tab, each server's models under its
//! name, over a Thread on a served model; a Thread on `gpu` waiting for a
//! place, two ahead; and a new chat's first send on `gpu` waiting the same.
//! The window is real; what the page reads is a fixture handed to its
//! `Source`, and the card's accounts a fixture in place of the machines'
//! (`accounts_shown`), as no scene runs Servers that hold accounts. Seeded
//! like the rest: nothing of the operator's.

use ferrite_client::cockpit::{EndpointHome, EndpointThere, SharedEndpoint};
use ferrite_core::account::{Account, AccountId, AccountLabel, AccountSet, Held, Record, Token};
use ferrite_core::endpoint::{Address, Endpoint, EndpointName};
use ferrite_core::protocol::{WireHeldAccount, WireHeldStatus};
use ferrite_core::provider::Provider;
use ferrite_core::{LimitWindow, MachineId, RateLimitWindow, RateLimits};
use ferrite_settings::accounts::{AccountsInputs, MachineFacts, SignIn};
use ferrite_ui::frame::settings::PageKey;
use ferrite_ui::source::Source;

use super::{DraftTarget, Scene, Setup};

/// Every state this module draws.
pub(super) const STATES: &[&str] = &[
    "settings-accounts",
    "settings-accounts-one",
    "accounts-name-step",
    "usage-pinned",
    "usage-following",
    "usage-codex",
    "usage-draft",
    "usage-page",
    "settings-accounts-servers",
    "accounts-server-refused",
    "picker-self-hosted",
    "settings-accounts-server-hosted",
    "accounts-server-edit",
    "thread-waiting-place",
    "draft-waiting-place",
];

pub(super) fn handles(state: &str) -> bool {
    STATES.contains(&state)
}

/// The account the many-accounts page shows.
const SHOWN: &str = "studio@work.example";

/// The server the servers' page shows.
const SHOWN_SERVER: &str = "gpu";

pub(super) fn build(state: &str) -> (Scene, Setup) {
    if state == "usage-draft" {
        return draft_usage();
    }
    if state == "usage-page" {
        return usage_page();
    }
    if state == "picker-self-hosted" {
        return served_picker();
    }
    if state == "thread-waiting-place" {
        return waiting_for_a_place();
    }
    if state == "draft-waiting-place" {
        return draft_waiting_for_a_place();
    }
    if state.starts_with("usage-") {
        return usage(state);
    }
    let inputs = match state {
        "settings-accounts-one" => one(),
        "settings-accounts-servers" => with_servers(),
        "settings-accounts-server-hosted" => with_hosted_server(),
        _ => many(),
    };
    let naming = state == "accounts-name-step";
    let server = matches!(state, "settings-accounts-servers" | "settings-accounts-server-hosted")
        .then(|| name(SHOWN_SERVER).account_id());
    let refused = state == "accounts-server-refused";
    let editing = state == "accounts-server-edit";
    let setup: Setup = Box::new(move |view, window, cx| {
        view.toggle_settings(cx);
        let Some(settings) = view.settings_sheet(cx) else {
            return;
        };
        settings.update(cx, |settings, cx| settings.show(PageKey::Accounts, cx));
        let page = settings.read(cx).accounts().clone();
        let source = Source::of(&cx.entity(), move |_, _: &(), _| Some(inputs.clone()));
        page.update(cx, |page, cx| page.read_from(source, cx));
        if let Some(server) = server {
            page.update(cx, |page, cx| page.select_endpoint(server, cx));
            return;
        }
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
        if naming {
            view.account_sheet(None, cx);
        }
        if refused {
            view.endpoint_sheet(ferrite_settings::endpoint::Purpose::Add, None, cx);
            if let Some(sheet) = view.sheets.read(cx).endpoint().cloned() {
                sheet.update(cx, |sheet, cx| {
                    sheet.type_and_submit(["gpu", "http://100.64.0.7:8080", "", "128k", "", "", "", ""], cx)
                });
            }
        }
        if editing {
            let kept = ferrite_settings::endpoint::Kept {
                name: SHOWN_SERVER.into(),
                address: "http://127.0.0.1:8080".into(),
                context: Some(131_072),
                hosting: gpu_hosting(),
                unloads: false,
            };
            view.endpoint_sheet(ferrite_settings::endpoint::Purpose::Edit(kept), None, cx);
        }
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
        held: Some(Held::Token(Token {
            provider: Provider::Claude,
            label: AccountLabel::default(),
            made_ms,
        })),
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

/// A reading of `window`, `used` of it, resetting `resets_in` seconds from now, read
/// `read_ago` seconds ago.
fn window(window: LimitWindow, used: f32, resets_in: u64, read_ago: u64) -> RateLimitWindow {
    RateLimitWindow {
        saved_at: Some(now_s() - read_ago),
        ..RateLimitWindow::new(window, used, Some(now_s() + resets_in))
    }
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
        reading: Vec::new(),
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
            named("alex@work.example", "Max 20x"),
            RateLimits::from([
                window(LimitWindow::five_hour(), 0.22, 2 * 3_600, 120),
                window(LimitWindow::weekly(), 0.41, 4 * 86_400, 120),
            ]),
        ),
        (
            Provider::Claude,
            studio,
            named(SHOWN, "Max 5x"),
            RateLimits::from([
                window(LimitWindow::five_hour(), 0.08, 3 * 3_600, 3_700),
                window(LimitWindow::weekly(), 0.93, 2 * 86_400, 3_700),
            ]),
        ),
        (
            Provider::Codex,
            Account::Cli,
            AccountLabel::default(),
            RateLimits::from([
                window(LimitWindow::five_hour(), 0.35, 3_600, 600),
                window(LimitWindow::weekly(), 0.62, 5 * 86_400, 600),
            ]),
        ),
        (
            Provider::Gemini,
            Account::Cli,
            AccountLabel::default(),
            RateLimits::from([
                window(LimitWindow::weekly(), 0.12, 6 * 86_400, 900),
            ]),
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
        endpoints: Vec::new(),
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
        named("alex@work.example", "Max 20x"),
        RateLimits::from([
            window(LimitWindow::five_hour(), 0.18, 4 * 3_600, 300),
            window(LimitWindow::weekly(), 0.36, 3 * 86_400, 300),
        ]),
    )];
    AccountsInputs {
        set,
        machines: vec![here],
        endpoints: Vec::new(),
    }
}

/// A Thread's plan-usage card up over its ring. `usage-pinned` pins the
/// Claude Thread to `studio@work.example` first.
fn usage(state: &str) -> (Scene, Setup) {
    let provider = match state {
        "usage-codex" => Provider::Codex,
        _ => Provider::Claude,
    };
    let mut scene = Scene::new(state);
    let shop = scene.project("shop");
    let (thread, feed) = scene.open(provider, &shop, "Checkout keeps the cart on a failed card");
    let _ = scene
        .core
        .send(thread, "A declined card empties the cart. Keep the cart.".into());
    feed.boot(provider, 40_000)
        .text("The cart now survives a declined card, and a test covers it.")
        .end(0.04);
    scene.core.pump();
    if state == "usage-pinned" {
        let ask = scene
            .core
            .pin_account(thread, Some(Account::Held(AccountId::new("b2-studio"))));
        let _ = scene.core.wait_for(ask);
    }
    let setup: Setup = Box::new(|view, _, cx| {
        let mut inputs = three();
        if let Some(here) = view.cockpit.read(cx).this_computer() {
            inputs.machines[0].key = here;
        }
        view.accounts_shown = Some(inputs);
        let pane = view.panes[0].identity;
        view.toggle_usage_card(pane, cx);
    });
    (scene, setup)
}

/// A new chat's plan-usage card up over its ring: a Claude draft pinned
/// to `studio@work.example` before its first send.
fn draft_usage() -> (Scene, Setup) {
    let mut scene = Scene::new("usage-draft");
    let shop = scene.project("shop");
    // A Thread to start from: a new chat opens in its Project.
    let _ = scene.open(Provider::Claude, &shop, "Checkout keeps the cart on a failed card");
    let setup: Setup = Box::new(|view, _, cx| {
        let mut inputs = three();
        if let Some(here) = view.cockpit.read(cx).this_computer() {
            inputs.machines[0].key = here;
        }
        view.accounts_shown = Some(inputs);
        view.open_draft_with_provider(DraftTarget::Main, Provider::Claude, cx);
        view.update_focused_draft(cx, |draft| {
            draft.binding.choose_pin(Some(Account::Held(AccountId::new("b2-studio"))));
        });
        let pane = view.panes[view.focused(cx)].identity;
        view.toggle_usage_card(pane, cx);
    });
    (scene, setup)
}

/// The Usage page with `many()`'s accounts, `alex@work.example` metered
/// for Opus alone besides, and past 80% of it.
fn usage_page() -> (Scene, Setup) {
    let setup: Setup = Box::new(|view, _, cx| {
        let mut inputs = many();
        inputs.machines[0].accounts[0]
            .3
            .put(window(LimitWindow::weekly().of("Opus"), 0.86, 4 * 86_400, 120));
        view.accounts_shown = Some(inputs);
        view.toggle_usage(cx);
    });
    (Scene::new("usage-page"), setup)
}

/// Three Claude accounts on this computer: two held, `alex@work.example`
/// active and `studio@work.example` past 80% of its week, and the CLI
/// signed in as `personal@home.example`, with no reading; Codex's CLI.
fn three() -> AccountsInputs {
    let mut set = AccountSet::default();
    set.apply(held("a1-work", 200));
    set.apply(held("b2-studio", 120));
    let work = Account::Held(AccountId::new("a1-work"));
    set.activate(Provider::Claude, work.clone(), 1);
    let mut here = machine("This computer", true);
    here.held = vec![
        holding("a1-work", 165, WireHeldStatus::Active),
        holding("b2-studio", 245, WireHeldStatus::Active),
    ];
    let none = RateLimits::default();
    here.accounts = vec![
        (
            Provider::Claude,
            work,
            named("alex@work.example", "Max 20x"),
            RateLimits::from([
                window(LimitWindow::five_hour(), 0.22, 2 * 3_600, 120),
                window(LimitWindow::weekly(), 0.71, 4 * 86_400, 120),
            ]),
        ),
        (
            Provider::Claude,
            Account::Held(AccountId::new("b2-studio")),
            named(SHOWN, "Max 5x"),
            RateLimits::from([
                window(LimitWindow::five_hour(), 0.08, 3 * 3_600, 600),
                window(LimitWindow::weekly(), 0.93, 2 * 86_400, 600),
            ]),
        ),
        (Provider::Claude, Account::Cli, named("personal@home.example", "Pro"), none),
        (
            Provider::Codex,
            Account::Cli,
            AccountLabel::default(),
            RateLimits::from([
                window(LimitWindow::five_hour(), 0.35, 3_600, 600),
                window(LimitWindow::weekly(), 0.62, 5 * 86_400, 600),
            ]),
        ),
    ];
    AccountsInputs {
        set,
        machines: vec![here],
        endpoints: Vec::new(),
    }
}

fn name(name: &str) -> EndpointName {
    EndpointName::parse(name).expect("a server's name")
}

/// A server added `made_days_ago`, serving `models` at `address`.
fn served(server: &str, address: &str, made_days_ago: i64, models: &[&str]) -> SharedEndpoint {
    SharedEndpoint {
        name: name(server),
        endpoint: Endpoint {
            address: Address::parse(address).expect("an address"),
            models: models.iter().map(|model| model.to_string()).collect(),
            context: None,
            made_ms: (now_s() as i64 - made_days_ago * 86_400) * 1000,
            home: ferrite_core::server::ServerId::new("0123456789abcdef0123456789abcdef"),
        },
        home: None,
        machines: Vec::new(),
    }
}

/// A server's home: `machine`, hosting it as `hosting` says, its server
/// saying nothing of itself.
fn at_home(machine: MachineId, hosting: ferrite_core::endpoint::Hosting) -> EndpointHome {
    EndpointHome {
        machine,
        hosting,
        reported: Default::default(),
        resting: None,
    }
}

/// `many()` and two servers: `gpu`, older, with a context window and four
/// models, held here and on mac-studio but not there yet on vps-syd, whose
/// Server could not take it; `studio`, one model, on a mac-studio whose
/// Ferrite is from before servers.
fn with_servers() -> AccountsInputs {
    let mut inputs = many();
    let keys: Vec<MachineId> = inputs.machines.iter().map(|machine| machine.key).collect();
    inputs.machines[2].failure = Some("vps-syd's Server did not answer".into());
    let mut gpu = served(
        "gpu",
        "http://100.64.0.7:8080",
        40,
        &["qwen3-coder-30b", "Qwen/Qwen3-235B-A22B-Instruct", "llama-4-scout-17b", "gpt-oss-120b"],
    );
    gpu.endpoint.context = Some(131_072);
    gpu.home = Some(at_home(keys[0], ferrite_core::endpoint::Hosting::default()));
    gpu.machines = vec![
        (keys[0], EndpointThere::Held),
        (keys[1], EndpointThere::Held),
        (keys[2], EndpointThere::Lacking),
    ];
    let mut studio = served("studio", "http://192.168.1.40:1234", 3, &["deepseek-v4-lite"]);
    studio.machines = vec![
        (keys[0], EndpointThere::Held),
        (keys[1], EndpointThere::Older),
        (keys[2], EndpointThere::Held),
    ];
    studio.home = Some(at_home(keys[2], ferrite_core::endpoint::Hosting::default()));
    inputs.endpoints = vec![studio, gpu];
    inputs
}

/// How mac-studio hosts `gpu`: two at once, started with a long command
/// line, stopped after 15 idle minutes.
fn gpu_hosting() -> ferrite_core::endpoint::Hosting {
    ferrite_core::endpoint::Hosting::parse(
        Some(2),
        Some("llama-server -m ~/models/qwen3-coder-30b-a3b-q4_k_m.gguf --port 8080 -c 131072 -ngl 99 --parallel 2"),
        Some("pkill -f llama-server"),
        Some(15),
    )
    .expect("a hosting")
}

/// `with_servers()`, `gpu` added on mac-studio, which listens on its own
/// loopback and hosts it as `gpu_hosting` says.
fn with_hosted_server() -> AccountsInputs {
    let mut inputs = with_servers();
    let studio_mac = inputs.machines[1].key;
    let gpu = inputs
        .endpoints
        .iter_mut()
        .find(|server| server.name.as_str() == SHOWN_SERVER)
        .expect("gpu");
    gpu.endpoint.address = Address::parse("http://127.0.0.1:8080").expect("an address");
    gpu.home = Some(at_home(studio_mac, gpu_hosting()));
    inputs
}

/// The model picker on its Self-hosted tab: a Thread on `gpu`'s
/// `qwen3-coder-30b`, whose Session announced Claude's models and the
/// models of `gpu` and `studio`.
fn served_picker() -> (Scene, Setup) {
    let mut scene = Scene::new("picker-self-hosted");
    let shop = scene.project("shop");
    let (thread, feed) = scene.open(Provider::Claude, &shop, "Checkout keeps the cart on a failed card");
    let mut models = crate::demo::world::claude_menu();
    for server in [
        served("gpu", "http://100.64.0.7:8080", 40, &["qwen3-coder-30b", "Qwen/Qwen3-235B-A22B-Instruct", "llama-4-scout-17b"]),
        served("studio", "http://192.168.1.40:1234", 3, &["deepseek-v4-lite", "gemma-4-27b"]),
    ] {
        models.extend(ferrite_core::endpoint::rows(&server.name, &server.endpoint.models));
    }
    feed.boot(Provider::Claude, 40_000)
        .ev(ferrite_core::SessionEvent::Models { models })
        .text("The cart now survives a declined card, and a test covers it.")
        .end(0.04);
    scene.core.pump();
    let _ = scene.core.set_model(thread, Some("@gpu/qwen3-coder-30b".into())).now();
    scene.core.pump();
    let setup: Setup = Box::new(move |view, _, cx| {
        view.open_provider_picker(thread, cx);
        if let Some(picker) = view.model_picker().map(|picker| picker.view.clone()) {
            picker.update(cx, |picker, cx| {
                picker.show_tab(super::super::model_picker::Tab::Origin(ferrite_ui::provider::Origin::SelfHosted), cx)
            });
        }
    });
    (scene, setup)
}

/// A Thread on `gpu`'s `qwen3-coder-30b` whose prompt is sent, its start
/// waiting for a place on `gpu`, two ahead of it.
fn waiting_for_a_place() -> (Scene, Setup) {
    let mut scene = Scene::new("thread-waiting-place");
    let shop = scene.project("shop");
    let (thread, _feed) = scene.open(Provider::Claude, &shop, "Checkout keeps the cart on a failed card");
    let _ = scene.core.set_model(thread, Some("@gpu/qwen3-coder-30b".into())).now();
    scene.core.pump();
    // Parked and revived on its served model, its next start waits.
    let _ = scene.core.park(thread).now();
    scene.waits.set(Some(ferrite_core::protocol::WireWait::Place { ahead: 2 }));
    let _ = scene.core.revive(thread).now();
    let _ = scene.core.send(thread, "A declined card empties the cart. Keep the cart.".into());
    scene.core.pump();
    (scene, Box::new(|_, _, _| {}))
}

/// A new chat on `gpu`'s `qwen3-coder-30b` whose first send waits for a
/// place on `gpu`, two ahead of it: the draft says so, its prompt still on
/// its line and its button stopping the start.
fn draft_waiting_for_a_place() -> (Scene, Setup) {
    let mut scene = Scene::new("draft-waiting-place");
    let shop = scene.project("shop");
    // A Thread to start from: a new chat opens in its Project.
    let _ = scene.open(Provider::Claude, &shop, "Checkout keeps the cart on a failed card");
    scene.core.pump();
    scene.waits.set(Some(ferrite_core::protocol::WireWait::Place { ahead: 2 }));
    let setup: Setup = Box::new(|view, _, cx| {
        view.open_draft_with_provider(DraftTarget::Main, Provider::Claude, cx);
        let served = ferrite_core::provider::ProviderChoice {
            provider: Provider::Claude,
            model: Some("@gpu/qwen3-coder-30b".into()),
        };
        view.update_focused_draft(cx, |draft| draft.binding.choose_provider(served, &[]));
        let composer = view.panes[view.focused(cx)].composer(cx);
        composer.update(cx, |composer, cx| {
            composer.set("A declined card empties the cart. Keep the cart.".into(), cx)
        });
        view.bootstrap_draft(view.focused(cx), cx);
    });
    (scene, setup)
}

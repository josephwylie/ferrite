//! A self-hosted model server (an Endpoint, ADR 0056) is a held account of
//! Claude: a window connects one by its address, its Server asks it what
//! it serves and keeps its key as it keeps a token, and the window carries
//! it to every machine whose Server keeps Endpoints, never to one before
//! them. A stand-in model server on this computer answers in its place.
//! Its home (ADR 0057) is the machine whose own address it is, else the
//! first that reaches it: it alone keeps how it is hosted, asks it again,
//! and takes a change of it.

use std::time::Instant;

use super::accounts::{hold, holding, on, sends_nothing_more, settle};
use super::environment::answered;
use super::*;
use ferrite_client::cockpit::{Cockpit, EndpointHome, EndpointThere, ServerState};
use ferrite_core::MachineId;
use ferrite_core::account::AccountId;
use ferrite_core::endpoint::Hosting;
use ferrite_core::protocol::{AccountsStep, Done, WireHeldEndpoint, WireHosting, Withheld};
use ferrite_core::server::ServerId;
use ferrite_engine::providers::endpoint::testing::{closed, serve};

const KEY: &str = "not-a-real-key";

/// A Server with no accounts; `before_endpoints`, one from before
/// Endpoints.
fn server(name: &str, before_endpoints: bool) -> Harness {
    serve_configured(
        scratch(name),
        None,
        Tuning::default(),
        Box::new(move |server: &mut Server| server.before_endpoints = before_endpoints),
    )
}

/// A model server that serves what `serving` lists when asked, and the
/// head of each request it was sent.
fn model_server(serving: &Arc<Mutex<Vec<&'static str>>>) -> (String, std::sync::mpsc::Receiver<String>) {
    let serving = Arc::clone(serving);
    let (address, heads) = serve(move || {
        let data: Vec<_> = serving.lock().unwrap().iter().map(|id| serde_json::json!({ "id": id })).collect();
        (200, serde_json::json!({ "data": data }).to_string())
    });
    (address.to_string(), heads)
}

fn gpu() -> AccountId {
    AccountId::new("gpu-box")
}

fn hosting() -> Hosting {
    Hosting::parse(Some(2), Some("qwen4 start"), Some("qwen4 stop"), Some(15)).unwrap()
}

/// Which Server `machine` runs.
fn server_id(window: &Cockpit, machine: MachineId) -> ServerId {
    match window.server(machine) {
        Some(ServerState::Attached { id: Some(id), .. }) => id,
        other => panic!("{machine:?} is attached: {other:?}"),
    }
}

fn connect(window: &mut Cockpit, address: &str) -> io::Result<WireHeldEndpoint> {
    let key = Some(Withheld::new(KEY));
    let asked = window.connect_endpoint("GPU Box".into(), address.into(), key, Some(65536), Some(hosting()), None)?;
    match answered(window, |_| Ok(asked))? {
        Done::Endpoint { endpoint } => Ok(endpoint),
        other => panic!("a connect answers with the Endpoint: {other:?}"),
    }
}

/// What `harness`'s `provider.list` lists of Claude's models.
fn claude_models(harness: &Harness) -> Vec<String> {
    let listed = call(harness).answer("1", "provider.list", serde_json::json!({}));
    let providers = listed["result"]["providers"].as_array().unwrap();
    let claude = providers.iter().find(|provider| provider["provider"] == "claude").unwrap();
    claude["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["model"].as_str().unwrap().to_string())
        .collect()
}

/// An Endpoint is held as what it served when asked, its key kept as a
/// token is and asked with; it is no subscription, and no provider's
/// active account; a refresh asks it again; one that does not answer is
/// refused in words, at once.
#[test]
fn an_endpoint_is_held_as_what_it_serves_and_asked_again_on_refresh() {
    let harness = server("endpoint-connect", false);
    let mut window = cockpit(&harness);
    let this = window.first_machine();
    let serving = Arc::new(Mutex::new(vec!["qwen3-coder"]));
    let (address, heads) = model_server(&serving);

    let held = connect(&mut window, &format!("{address}/v1/")).unwrap();
    assert_eq!(held.id, gpu(), "named as the operator typed it, made a name");
    assert_eq!(held.endpoint.address.to_string(), address, "its address without /v1");
    assert_eq!(held.endpoint.models, ["qwen3-coder"]);
    assert_eq!(held.endpoint.context, Some(65536));
    assert_eq!(held.endpoint.home, server_id(&window, this), "loopback is every computer's: its home is the Server that reached it");
    assert_eq!(held.hosting, Some(WireHosting::from(&hosting())));
    let head = heads.recv_timeout(PATIENCE).unwrap().to_ascii_lowercase();
    assert!(head.contains(&format!("authorization: bearer {KEY}")), "{head}");

    let Done::HeldAccounts { accounts, endpoints, .. } = on(&mut window, this, AccountsStep::List).unwrap() else {
        panic!("a list answers with the accounts");
    };
    assert!(accounts.is_empty(), "an Endpoint is no subscription: {accounts:?}");
    assert_eq!(endpoints, vec![held.clone()]);
    let taken = on(&mut window, this, AccountsStep::Take { id: gpu() }).unwrap();
    assert!(matches!(taken, Done::AccountToken { token, .. } if token.reveal() == KEY));
    assert_eq!(
        holding(&harness.dir, KEY),
        vec![harness.dir.join("accounts").join("gpu-box.token")],
        "only its own file holds the key"
    );
    assert!(claude_models(&harness).contains(&"@gpu-box/qwen3-coder".to_string()));

    let activate = AccountsStep::Activate {
        provider: Provider::Claude,
        account: (&ferrite_core::account::Account::Held(gpu())).into(),
        set_ms: None,
    };
    let refused = on(&mut window, this, activate).unwrap_err().to_string();
    assert!(refused.contains("gpu-box is a self-hosted server"), "{refused}");
    let again = connect(&mut window, &address).unwrap_err().to_string();
    assert!(again.contains("gpu-box is held already"), "{again}");
    let renewed = on(&mut window, this, AccountsStep::Renew { id: gpu() }).unwrap_err().to_string();
    assert!(renewed.contains("gpu-box is a self-hosted server"), "no sign-in ever writes a token over its key: {renewed}");

    // As a window carries one homed on another computer: one homed here
    // is this Server's own.
    let homed_elsewhere = ferrite_core::protocol::WireEndpoint {
        home: ServerId::new("fedcba9876543210fedcba9876543210"),
        ..held.endpoint.clone()
    };
    let put = |id: &str, token: &str| AccountsStep::Put {
        id: AccountId::new(id),
        provider: Provider::Claude,
        label: Default::default(),
        made_ms: 1,
        token: Withheld::new(token),
        changed_ms: Some(1),
        endpoint: Some(homed_elsewhere.clone()),
    };
    assert!(on(&mut window, this, put("Not_A_Name", KEY)).is_err(), "an Endpoint's id is its name");
    assert!(matches!(on(&mut window, this, put("keyless", "  ")), Ok(Done::Changed { changed: true })));
    let taken = on(&mut window, this, AccountsStep::Take { id: AccountId::new("keyless") }).unwrap();
    assert!(matches!(taken, Done::AccountToken { token, .. } if token.reveal() == "none"), "a blank key is kept as none");

    serving.lock().unwrap().push("llama-4");
    let refreshed = answered(&mut window, |window| window.refresh_endpoint(gpu())).unwrap();
    let Done::Endpoint { endpoint } = refreshed else {
        panic!("a refresh answers with the Endpoint: {refreshed:?}");
    };
    assert_eq!(endpoint.endpoint.models, ["qwen3-coder", "llama-4"]);
    pump_until(&mut window, |window| {
        window.endpoints().first().is_some_and(|shared| shared.endpoint.models.len() == 2)
    });
    assert!(claude_models(&harness).contains(&"@gpu-box/llama-4".to_string()));

    let asked = Instant::now();
    let none = answered(&mut window, |window| {
        window.connect_endpoint("cold".into(), closed().to_string(), None, None, None, None)
    })
    .unwrap_err()
    .to_string();
    assert!(none.contains("cold did not answer at"), "{none}");
    assert!(asked.elapsed() < Duration::from_secs(4), "refused at once, not after the CLI's minutes");
}

/// An Endpoint connected on one computer reaches every machine whose
/// Server keeps Endpoints, key and all, and lists its models there; a
/// Server from before Endpoints is never given one, and the window says
/// why. Settled, nothing more is sent.
#[test]
fn an_endpoint_reaches_every_server_that_keeps_one_and_no_older_one() {
    let here = server("endpoint-shared", false);
    let there = server("endpoint-shared-box", false);
    let older = server("endpoint-shared-older", true);
    let mut window = cockpit(&here);
    let this = window.first_machine();
    let other = hold(&mut window, &there, "box");
    let old = hold(&mut window, &older, "old");
    let (address, _heads) = model_server(&Arc::new(Mutex::new(vec!["qwen3-coder"])));

    connect(&mut window, &address).unwrap();
    settle(&mut [&mut window], |windows| {
        windows[0]
            .endpoints()
            .first()
            .is_some_and(|shared| shared.machines.contains(&(other, EndpointThere::Held)))
    });
    let taken = on(&mut window, other, AccountsStep::Take { id: gpu() }).unwrap();
    assert!(matches!(taken, Done::AccountToken { token, .. } if token.reveal() == KEY), "its key went with it");
    assert!(claude_models(&there).contains(&"@gpu-box/qwen3-coder".to_string()));

    let shared = window.endpoints();
    assert_eq!(shared.len(), 1);
    let mut machines = shared[0].machines.clone();
    machines.sort_by_key(|(machine, _)| *machine);
    let mut expected = vec![
        (this, EndpointThere::Held),
        (other, EndpointThere::Held),
        (old, EndpointThere::Older),
    ];
    expected.sort_by_key(|(machine, _)| *machine);
    assert_eq!(machines, expected);
    let Done::HeldAccounts { accounts, endpoints, .. } = on(&mut window, old, AccountsStep::List).unwrap() else {
        panic!("a list answers with the accounts");
    };
    assert!(accounts.is_empty() && endpoints.is_empty(), "the older Server holds nothing: {accounts:?}");
    assert!(on(&mut window, old, AccountsStep::Take { id: gpu() }).is_err());
    assert!(!claude_models(&older).iter().any(|model| model.starts_with('@')));
    let on_old = ferrite_core::ThreadKey::new(old, ferrite_core::ThreadId::new(1));
    let refused = window.set_model(on_old, Some("@gpu-box/qwen3-coder".into())).now().unwrap_err().to_string();
    assert!(refused.contains("update Ferrite there"), "never sent to run on its own sign-in: {refused}");
    sends_nothing_more(&mut [&mut window]);
}

/// Only an Endpoint's home lists how it is hosted, asks it again or takes
/// a change of it; the other machine refuses either in words. A change
/// with no key keeps its key; one its server does not answer is refused
/// and changes nothing. A name no machine reaches is refused in this
/// computer's words, once every machine was asked.
#[test]
fn an_endpoint_is_changed_only_on_its_home() {
    let here = server("endpoint-home", false);
    let there = server("endpoint-home-box", false);
    let mut window = cockpit(&here);
    let this = window.first_machine();
    let other = hold(&mut window, &there, "box");
    let (address, _heads) = model_server(&Arc::new(Mutex::new(vec!["qwen3-coder"])));

    connect(&mut window, &address).unwrap();
    settle(&mut [&mut window], |windows| {
        windows[0]
            .endpoints()
            .first()
            .is_some_and(|shared| shared.machines.contains(&(other, EndpointThere::Held)))
    });
    let shared = window.endpoints().remove(0);
    let home = EndpointHome {
        machine: this,
        hosting: hosting(),
        reported: Default::default(),
        resting: None,
    };
    assert_eq!(shared.home, Some(home), "its server says nothing of itself");
    let Done::HeldAccounts { endpoints, .. } = on(&mut window, other, AccountsStep::List).unwrap() else {
        panic!("a list answers with the accounts");
    };
    assert_eq!(endpoints[0].hosting, None, "kept by its home alone");

    let change = AccountsStep::Edit {
        id: gpu(),
        address: address.clone(),
        key: None,
        context: Some(1000),
        hosting: WireHosting::default(),
    };
    let refused = on(&mut window, other, change).unwrap_err().to_string();
    assert!(refused.contains("added on another computer"), "{refused}");
    let again = AccountsStep::Connect {
        name: gpu().as_str().into(),
        address: address.clone(),
        key: None,
        context: None,
        hosting: None,
    };
    let refused = on(&mut window, this, again).unwrap_err().to_string();
    assert!(refused.contains("held already"), "a connect never changes one: {refused}");
    let refused = on(&mut window, other, AccountsStep::Refresh { id: gpu() }).unwrap_err().to_string();
    assert!(refused.contains("added on another computer"), "{refused}");

    let edit = |window: &mut Cockpit, address: String| {
        answered(window, |window| window.edit_endpoint(gpu(), address, Some(Withheld::new(" ")), Some(1000), Hosting::default()))
    };
    let Done::Endpoint { endpoint } = edit(&mut window, address.clone()).unwrap() else {
        panic!("a change answers with the Endpoint");
    };
    assert_eq!(endpoint.endpoint.context, Some(1000));
    assert_eq!(endpoint.hosting, Some(WireHosting::default()), "hosted as the change says: no slots, no power");
    let taken = on(&mut window, this, AccountsStep::Take { id: gpu() }).unwrap();
    assert!(matches!(taken, Done::AccountToken { token, .. } if token.reveal() == KEY), "a blank key keeps its key");
    let unanswered = edit(&mut window, closed().to_string()).unwrap_err().to_string();
    assert!(unanswered.contains("did not answer at"), "{unanswered}");
    let set = window.account_set();
    let kept = set.held(&gpu()).and_then(|held| held.endpoint()).unwrap();
    assert_eq!(kept.address.to_string(), address, "a change refused changes nothing");

    let off = closed().to_string();
    let started = answered(&mut window, |window| window.edit_endpoint(gpu(), off.clone(), None, Some(1000), hosting()));
    let Done::Endpoint { endpoint } = started.unwrap() else {
        panic!("a change answers with the Endpoint");
    };
    assert_eq!(endpoint.endpoint.address.to_string(), off, "one its home starts is changed while it is off");
    assert_eq!(endpoint.endpoint.models, ["qwen3-coder"], "its list stands until it is woken");
    assert_eq!(endpoint.hosting, Some(WireHosting::from(&hosting())));

    let none = answered(&mut window, |window| {
        window.connect_endpoint("cold".into(), closed().to_string(), None, None, None, None)
    })
    .unwrap_err()
    .to_string();
    assert!(none.contains("cold did not answer at"), "{none}");
    assert!(window.endpoints().iter().all(|shared| shared.name.as_str() != "cold"));
}

/// A Server tells whose an address is from this computer's own addresses,
/// asking nothing there; and refuses to add a server at one of them that
/// does not answer in words that name this computer, whose server it is.
#[test]
fn a_server_tells_its_own_addresses_and_names_itself_when_one_is_silent() {
    use ferrite_core::endpoint::Whose;
    let harness = server("endpoint-whose", false);
    let mut window = cockpit(&harness);
    let this = window.first_machine();
    // The address a datagram to TEST-NET-1 would leave from: connecting a
    // UDP socket sends nothing.
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("192.0.2.1:9").expect("a route off this computer");
    let own = socket.local_addr().unwrap().ip();
    let silent = std::net::TcpListener::bind((own, 0)).unwrap().local_addr().unwrap();
    let whose = |window: &mut Cockpit, address: String| on(window, this, AccountsStep::Whose { address });
    for (address, said) in [
        (format!("http://{silent}"), Whose::Here),
        ("http://127.0.0.1:8080".into(), Whose::Everywhere),
        ("http://192.0.2.1:8080".into(), Whose::Elsewhere),
    ] {
        assert_eq!(whose(&mut window, address.clone()).unwrap(), Done::Whose { whose: said }, "{address}");
    }

    let refused = answered(&mut window, |window| window.connect_endpoint("gpu".into(), format!("http://{silent}"), None, None, None, None))
        .unwrap_err();
    let machine = crate::delegates::this_computer();
    assert_eq!(refused.kind(), io::ErrorKind::HostUnreachable);
    assert!(
        refused.to_string().ends_with(&format!("That address is {machine}'s own, so gpu is added on {machine} alone.")),
        "{refused}"
    );
    assert!(window.endpoints().is_empty(), "nothing was kept");
}

/// A change, a refresh and a removal of an Endpoint homed on another
/// machine than this computer go to that machine, its home, which keeps
/// how it is hosted as the change says.
#[test]
fn an_endpoint_homed_on_another_machine_is_changed_there() {
    let here = server("endpoint-away-here", false);
    let there = server("endpoint-away-box", false);
    let mut window = cockpit(&here);
    let other = hold(&mut window, &there, "box");
    let (address, _heads) = model_server(&Arc::new(Mutex::new(vec!["qwen3-coder"])));
    let connect = AccountsStep::Connect {
        name: gpu().as_str().into(),
        address: address.clone(),
        key: Some(Withheld::new(KEY)),
        context: None,
        hosting: Some(WireHosting::from(&hosting())),
    };
    let Done::Endpoint { endpoint } = on(&mut window, other, connect).unwrap() else {
        panic!("a connect answers with the Endpoint");
    };
    assert_eq!(endpoint.endpoint.home, server_id(&window, other));
    pump_until(&mut window, |window| window.endpoints().first().is_some_and(|shared| shared.home.as_ref().is_some_and(|home| home.machine == other)));

    let one_slot = Hosting::parse(Some(1), None, None, None).unwrap();
    let changed = answered(&mut window, |window| window.edit_endpoint(gpu(), address.clone(), None, Some(2048), one_slot.clone()));
    let Done::Endpoint { endpoint } = changed.unwrap() else {
        panic!("a change answers with the Endpoint");
    };
    assert_eq!((endpoint.endpoint.context, endpoint.hosting), (Some(2048), Some(WireHosting::from(&one_slot))));
    let refreshed = answered(&mut window, |window| window.refresh_endpoint(gpu())).unwrap();
    assert!(matches!(refreshed, Done::Endpoint { .. }), "{refreshed:?}");
    let removed = answered(&mut window, |window| window.remove_account(gpu())).unwrap();
    assert!(matches!(removed, Done::Changed { changed: true }), "{removed:?}");
    let Done::HeldAccounts { endpoints, .. } = on(&mut window, other, AccountsStep::List).unwrap() else {
        panic!("a list answers with the accounts");
    };
    assert!(endpoints.is_empty(), "removed on its home");
}

/// Places on an Endpoint are held from another computer over its home's
/// API, as a Session there takes one: the second waits in line while the
/// first holds the one slot, which is then wanted, and is seated once the
/// first is given back. The home refuses a name it is not home to, and a
/// home no machine here is linked to is refused in words.
#[test]
fn a_place_is_held_from_another_computer_over_its_homes_api() {
    use crate::places::{Holders, Spot};
    use std::sync::atomic::AtomicBool;
    let home = server("endpoint-place-home", false);
    let mut window = cockpit(&home);
    let (address, _heads) = model_server(&Arc::new(Mutex::new(vec!["qwen3-coder"])));
    let one_slot = Hosting::parse(Some(1), None, None, None).unwrap();
    let asked = window.connect_endpoint("gpu".into(), address, None, None, Some(one_slot), None).unwrap();
    answered(&mut window, |_| Ok(asked)).unwrap();
    let home_id = server_id(&window, window.first_machine());

    let settings = scratch("endpoint-place-there");
    std::fs::write(settings.join("settings.json"), r#"{"machines":[{"name":"pc","target":"me@pc"}]}"#).unwrap();
    let api = home.api.clone();
    let dial = move |_: &ferrite_core::machine::Machine| fake_ssh(api.clone(), Arc::default());
    let peers = Arc::new(crate::peers::Peers::with(settings, Box::new(dial), Box::new(Instant::now)));
    let holders = Arc::new(Holders::new(peers, &ServerId::new("fedcba9876543210fedcba9876543210")));
    let gpu = ferrite_core::endpoint::EndpointName::parse("gpu").unwrap();

    let first = holders.take(&home_id, &gpu, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    assert!(!first.wanted());
    let (told, moves) = std::sync::mpsc::channel();
    let second = {
        let (holders, home_id, gpu) = (Arc::clone(&holders), home_id.clone(), gpu.clone());
        std::thread::spawn(move || {
            holders.take(&home_id, &gpu, &mut |spot| drop(told.send(spot.clone())), &AtomicBool::new(false))
        })
    };
    assert_eq!(moves.recv_timeout(PATIENCE).unwrap(), Spot::Waiting { ahead: 0 });
    pump_until(&mut window, |_| first.wanted());
    drop(first);
    let second = second.join().unwrap().unwrap();
    assert!(!second.wanted());

    let elsewhere = call(&home).answer(
        "1",
        "endpoint.hold",
        serde_json::json!({ "endpoint": "studio", "holder": "h-1" }),
    );
    let refused = elsewhere["error"]["message"].as_str().unwrap_or_else(|| panic!("{elsewhere}"));
    assert!(refused.contains("studio is no self-hosted server") && refused.ends_with("Nothing ran."), "{refused}");
    let unlinked = holders
        .take(&ServerId::new("00000000000000000000000000000000"), &gpu, &mut |_| {}, &AtomicBool::new(false))
        .err()
        .unwrap();
    assert_eq!(unlinked, "gpu lives on another computer, which this one is not linked to. Nothing ran.");
}

/// A server added with no slots typed, which says it serves one request at
/// a time (`/props`), seats one Session at a time: the next waits in line.
/// What it said of itself, its context window too, its home tells the
/// window, apart from what the operator typed; and tells it again after a
/// Refresh that finds the same models but hears a new count.
#[test]
fn a_server_that_says_it_has_one_slot_seats_one_session_at_a_time() {
    use crate::places::{Holders, Spot};
    use ferrite_core::protocol::WireReported;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    let home = server("endpoint-reported-home", false);
    let mut window = cockpit(&home);
    let slots = Arc::new(AtomicU32::new(1));
    let says = Arc::clone(&slots);
    let (address, _heads) = ferrite_engine::providers::endpoint::testing::headed("server: llama.cpp", move |path| match path {
        "/props" => (200, format!(r#"{{"total_slots":{},"default_generation_settings":{{"n_ctx":131072}}}}"#, says.load(Ordering::SeqCst))),
        _ => (200, r#"{"data":[{"id":"qwen4","context_length":131072}]}"#.into()),
    });
    let asked = window.connect_endpoint("gpu".into(), address.to_string(), None, None, None, None).unwrap();
    let Done::Endpoint { endpoint } = answered(&mut window, |_| Ok(asked)).unwrap() else {
        panic!("a connect answers with the Endpoint");
    };
    assert_eq!(endpoint.hosting, Some(WireHosting::default()), "nothing typed");
    assert_eq!(endpoint.endpoint.context, None, "nothing typed");
    assert_eq!(endpoint.reported, Some(WireReported { kind: Some(ferrite_core::endpoint::Kind::LlamaCpp), context: Some(131_072), slots: Some(1), unloads: false }));
    pump_until(&mut window, |window| {
        let home = window.endpoints().first().and_then(|shared| shared.home.clone());
        home.is_some_and(|home| home.reported.slots.map(|slots| slots.get()) == Some(1) && home.hosting.slots.is_none())
    });
    let home_id = server_id(&window, window.first_machine());

    let settings = scratch("endpoint-reported-there");
    std::fs::write(settings.join("settings.json"), r#"{"machines":[{"name":"pc","target":"me@pc"}]}"#).unwrap();
    let api = home.api.clone();
    let dial = move |_: &ferrite_core::machine::Machine| fake_ssh(api.clone(), Arc::default());
    let peers = Arc::new(crate::peers::Peers::with(settings, Box::new(dial), Box::new(Instant::now)));
    let holders = Arc::new(Holders::new(peers, &ServerId::new("fedcba9876543210fedcba9876543210")));
    let gpu = ferrite_core::endpoint::EndpointName::parse("gpu").unwrap();
    let first = holders.take(&home_id, &gpu, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    let (told, moves) = std::sync::mpsc::channel();
    let second = {
        let (holders, home_id, gpu) = (Arc::clone(&holders), home_id.clone(), gpu.clone());
        std::thread::spawn(move || holders.take(&home_id, &gpu, &mut |spot| drop(told.send(spot.clone())), &AtomicBool::new(false)))
    };
    assert_eq!(moves.recv_timeout(PATIENCE).unwrap(), Spot::Waiting { ahead: 0 }, "the second waits in line");
    drop(first);
    assert!(second.join().unwrap().is_ok(), "seated once the first is given back");

    slots.store(2, Ordering::SeqCst);
    let refreshed = answered(&mut window, |window| window.refresh_endpoint(AccountId::new("gpu"))).unwrap();
    let Done::Endpoint { endpoint } = refreshed else {
        panic!("a refresh answers with the Endpoint: {refreshed:?}");
    };
    assert_eq!(endpoint.endpoint.models, ["qwen4"], "the same models");
    pump_until(&mut window, |window| {
        let home = window.endpoints().first().and_then(|shared| shared.home.clone());
        home.is_some_and(|home| home.reported.slots.map(|slots| slots.get()) == Some(2))
    });
}

/// The places a Server named `here` takes, from its own `places` on the
/// servers it is home to, else from `home` over Peers set up in
/// `settings`, each connection carried as `ferrited endpoint-bridge`
/// carries it on the home.
fn taking(
    home: &Harness,
    settings: &Path,
    here: ServerId,
    places: crate::places::Places,
    held: Arc<crate::accounts::Accounts>,
) -> crate::places::Taken {
    use crate::places::{DialEndpoint, Holders, Taken};
    use ferrite_core::machine::Tunnel;
    std::fs::write(settings.join("settings.json"), r#"{"machines":[{"name":"pc","target":"me@pc"}]}"#).unwrap();
    let api = home.api.clone();
    let dial = move |_: &ferrite_core::machine::Machine| fake_ssh(api.clone(), Arc::default());
    let peers = Arc::new(crate::peers::Peers::with(settings.to_path_buf(), Box::new(dial), Box::new(Instant::now)));
    let bridge_api = home.api.clone();
    let carry: DialEndpoint = Box::new(move |_, name| {
        let (api, name) = (bridge_api.clone(), name.as_str().to_owned());
        Box::new(move || {
            let target = crate::bridge::carried_target(&api, &name)?;
            let stream = std::net::TcpStream::connect(target)?;
            Ok(Tunnel {
                from: Box::new(stream.try_clone()?),
                to: Box::new(stream),
                ended: Box::new(|| None),
            })
        })
    });
    Taken::dialing(places, Holders::new(peers, &here), held, here, carry)
}

/// The places a Server on another computer than `home` takes: it keeps
/// the Endpoints `home` keeps, home and all, and is home to none.
fn elsewhere(home: &Harness, name: &str) -> crate::places::Taken {
    let settings = scratch(name);
    std::fs::create_dir_all(settings.join("accounts")).unwrap();
    let kept = |dir: &Path| dir.join("accounts").join("accounts.json");
    std::fs::copy(kept(&home.dir), kept(&settings)).unwrap();
    let here = ServerId::new("fedcba9876543210fedcba9876543210");
    let held = Arc::new(crate::accounts::Accounts::open(ferrite_engine::store::Store::open(settings.join("threads")).unwrap().documents(), &settings, crate::accounts::Vault::Files, here.clone()));
    let none_here = crate::places::Places::hosted(Arc::clone(&held), &settings, Arc::new(Instant::now));
    taking(home, &settings, here, none_here, held)
}

/// A Session on another computer than its server's home takes its place
/// there over Peers before its CLI starts, and reaches the server, which
/// listens on its home's loopback, through a listener on its own computer
/// that carries each connection home: asked with its key, as the CLI asks.
/// A second waits in line, its start showing the wait, while the first
/// holds the one slot, which is then wanted; it is seated once the first
/// is given back. A third, cancelled while it waits, is refused.
#[test]
fn a_served_session_on_another_computer_takes_its_place_and_its_connections_are_carried() {
    use ferrite_core::endpoint::{Address, EndpointName};
    use ferrite_core::protocol::WireWait;
    use ferrite_engine::session::Starting;
    use ferrite_engine::spawner::Places as _;
    use std::io::{Read, Write};
    use std::sync::atomic::Ordering;

    let home = server("endpoint-taken-home", false);
    let mut window = cockpit(&home);
    let (address, heads) = model_server(&Arc::new(Mutex::new(vec!["qwen3-coder"])));
    let one_slot = Hosting::parse(Some(1), None, None, None).unwrap();
    let key = Some(Withheld::new(KEY));
    let asked = window.connect_endpoint("gpu".into(), address.clone(), key, None, Some(one_slot), None).unwrap();
    answered(&mut window, |_| Ok(asked)).unwrap();
    while heads.try_recv().is_ok() {}

    let taking = Arc::new(elsewhere(&home, "endpoint-taken-there"));
    let gpu = EndpointName::parse("gpu").unwrap();
    let served = Address::parse(&address).unwrap();

    let first = taking.take(&gpu, &served, &Starting::default()).unwrap();
    let carried = first.address().clone();
    assert!(carried.is_loopback() && carried != served, "carried by a listener here: {carried}");
    // The home asks its server whether it answers as it seats a place.
    let carried_here = |head: &String| head.contains(&format!("host: {}", carried.target()));
    let next_carried = || loop {
        let head = heads.recv_timeout(PATIENCE).unwrap();
        if carried_here(&head) {
            break head;
        }
    };
    ferrite_engine::providers::endpoint::ready(&gpu, &carried, ferrite_engine::providers::endpoint::Reached::At(&carried), &Withheld::new(KEY), "qwen3-coder").unwrap();
    let ready = next_carried();
    assert!(ready.starts_with("GET /v1/models ") && ready.contains(KEY), "asked with its key: {ready}");
    let mut stream = std::net::TcpStream::connect(carried.target()).unwrap();
    let target = carried.target();
    write!(
        stream,
        "POST /v1/messages HTTP/1.1\r\nhost: {target}\r\nauthorization: Bearer {KEY}\r\ncontent-type: application/json\r\ncontent-length: 0\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let head = next_carried();
    assert!(head.starts_with("POST /v1/messages ") && head.contains(&format!("Bearer {KEY}")), "{head}");

    let waits = |starting: &Arc<Starting>| {
        let (taking, gpu, served, starting) = (Arc::clone(&taking), gpu.clone(), served.clone(), Arc::clone(starting));
        std::thread::spawn(move || taking.take(&gpu, &served, &starting))
    };
    let second_start = Arc::new(Starting::default());
    let second = waits(&second_start);
    pump_until(&mut window, |_| second_start.waiting() == Some(WireWait::Place { ahead: 0 }));
    pump_until(&mut window, |_| first.wanted());
    drop(first);
    let second = second.join().unwrap().unwrap();
    assert!(!second.wanted() && second.address().is_loopback());

    let third_start = Arc::new(Starting::default());
    let third = waits(&third_start);
    pump_until(&mut window, |_| third_start.waiting() == Some(WireWait::Place { ahead: 0 }));
    third_start.cancelled().store(true, Ordering::Relaxed);
    let refused = third.join().unwrap().err().unwrap();
    assert_eq!(refused, "The wait for gpu was cancelled. Nothing ran.");
}

/// A server Ferrite frees is freed by its home: while a place on it is
/// held every window is told it is in use; given back, the moment it is
/// due; once its idle minutes pass, its home has it unload its models with
/// its own key, and every window is told it is rested. A park of the last
/// place frees it at once.
#[test]
fn a_home_frees_its_servers_gpu_and_tells_each_window_where_it_stands() {
    use crate::places::Places;
    use ferrite_core::endpoint::{EndpointName, Resting};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    let dir = scratch("endpoint-frees");
    let stepped = Arc::new(AtomicU64::new(0));
    let (installed, places) = std::sync::mpsc::channel();
    let (read, logs) = (Arc::clone(&stepped), dir.clone());
    let configure = move |server: &mut Server| {
        let origin = Instant::now();
        let clock = Arc::new(move || origin + Duration::from_secs(read.load(Ordering::SeqCst)));
        server.places = Places::hosted(Arc::clone(&server.held), &logs, clock);
        installed.send(server.places.clone()).unwrap();
    };
    let harness = serve_configured(dir, None, Tuning::default(), Box::new(configure));
    let places = places.recv_timeout(PATIENCE).unwrap();
    let mut window = cockpit(&harness);
    let (address, heads) = ferrite_engine::providers::endpoint::testing::routes(|path| match path {
        "/health" => (200, r#"{"status":"ok","max_context":32768,"service":"strata"}"#.into()),
        "/v1/models" => (200, r#"{"data":[{"id":"qwen4"}]}"#.into()),
        "/unload" => (200, r#"{"status":"unloaded"}"#.into()),
        _ => (404, "{}".into()),
    });
    let freed = Hosting::unloading(None, Some(1)).unwrap();
    let asked = window.connect_endpoint("gpu".into(), address.to_string(), Some(Withheld::new(KEY)), None, Some(freed), None).unwrap();
    answered(&mut window, |_| Ok(asked)).unwrap();

    let resting = |window: &Cockpit| window.endpoints().first().and_then(|shared| shared.home.as_ref()?.resting);
    let place = places.take(&EndpointName::parse("gpu").unwrap(), &mut |_| {}, &AtomicBool::new(false)).unwrap();
    pump_until(&mut window, |window| resting(window) == Some(Resting::InUse));
    drop(place);
    pump_until(&mut window, |window| matches!(resting(window), Some(Resting::Due { .. })));
    assert!(!heads.try_iter().any(|head| head.starts_with("POST")), "nothing unloads before its minute");
    stepped.store(60, Ordering::SeqCst);
    pump_until(&mut window, |window| resting(window) == Some(Resting::Rested));
    let unload = heads.try_iter().find(|head| head.starts_with("POST ")).expect("it was asked to unload");
    assert!(unload.starts_with("POST /unload "), "{unload}");
    assert!(unload.to_ascii_lowercase().contains(&format!("x-api-key: {KEY}")), "with its own key: {unload}");

    // Parked, the last place frees it at once, its idle minute not passed.
    let place = places.take(&EndpointName::parse("gpu").unwrap(), &mut |_| {}, &AtomicBool::new(false)).unwrap();
    pump_until(&mut window, |window| resting(window) == Some(Resting::InUse));
    place.give_back(ferrite_core::endpoint::GivenBack::Parked);
    pump_until(&mut window, |window| resting(window) == Some(Resting::Rested));
    assert!(heads.try_iter().any(|head| head.starts_with("POST /unload ")), "it was asked to unload again");
}

/// A park gives a place back the way it was taken, saying why: one held
/// on its server's home, and one held from another computer, whose reason
/// reaches the home through its API. Either way the home frees the server
/// at once, its idle minutes far off.
#[test]
fn a_park_frees_the_gpu_wherever_its_place_was_taken() {
    use ferrite_core::endpoint::{Address, EndpointName, GivenBack, Resting};
    use ferrite_engine::session::Starting;
    use ferrite_engine::spawner::Places as _;

    let (installed, kept) = std::sync::mpsc::channel();
    let configure = move |server: &mut Server| installed.send((server.places.clone(), Arc::clone(&server.held))).unwrap();
    let home = serve_configured(scratch("endpoint-park-home"), None, Tuning::default(), Box::new(configure));
    let (places, held) = kept.recv_timeout(PATIENCE).unwrap();
    let mut window = cockpit(&home);
    let (address, heads) = ferrite_engine::providers::endpoint::testing::routes(|path| match path {
        "/health" => (200, r#"{"status":"ok","max_context":32768,"service":"strata"}"#.into()),
        "/v1/models" => (200, r#"{"data":[{"id":"qwen4"}]}"#.into()),
        "/unload" => (200, r#"{"status":"unloaded"}"#.into()),
        _ => (404, "{}".into()),
    });
    let freed = Hosting::unloading(None, Some(10)).unwrap();
    let asked = window.connect_endpoint("gpu".into(), address.to_string(), Some(Withheld::new(KEY)), None, Some(freed), None).unwrap();
    answered(&mut window, |_| Ok(asked)).unwrap();
    let home_id = server_id(&window, window.first_machine());

    let resting = |window: &Cockpit| window.endpoints().first().and_then(|shared| shared.home.as_ref()?.resting);
    let (gpu, served) = (EndpointName::parse("gpu").unwrap(), Address::parse(&address.to_string()).unwrap());
    let here = taking(&home, &scratch("endpoint-park-here"), home_id, places, held);
    let there = elsewhere(&home, "endpoint-park-there");
    for (taken, way) in [(here, "here"), (there, "there")] {
        let place = taken.take(&gpu, &served, &Starting::default()).unwrap();
        pump_until(&mut window, |window| resting(window) == Some(Resting::InUse));
        place.give_back(GivenBack::Parked);
        pump_until(&mut window, |window| resting(window) == Some(Resting::Rested));
        assert!(heads.try_iter().any(|head| head.starts_with("POST /unload ")), "{way}: asked to unload");
    }
}

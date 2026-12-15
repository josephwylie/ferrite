//! Settings › Accounts' self-hosted servers in the window, against box's
//! real Server and a stand-in model server: Edit opens the sheet filled in
//! as the server's home keeps it and Save changes that server there; a
//! kept server brings Settings › Accounts back with it selected; what a
//! Refresh comes to, refused or done, reaches the page; and the card's
//! "Free the GPU when idle" changes how the home hosts it.

use super::*;
use ferrite_client::cockpit::ServerState;
use ferrite_core::account::AccountId;
use ferrite_core::endpoint::Hosting;
use ferrite_ui::frame::settings::{AccountMenu, AccountsPage, DetailBody, PageKey};
use ferrite_ui::testing::click;

/// What the stand-in model server answers now: its status and its body.
type Answers = Arc<Mutex<(u16, String)>>;

/// A model server serving `models`, at the address it answers on.
fn model_server(models: &[&str]) -> (String, Answers) {
    let answers: Answers = Arc::new(Mutex::new((200, serving(models))));
    let answering = Arc::clone(&answers);
    let (address, _heads) = ferrite_engine::providers::endpoint::testing::serve(move || answering.lock().unwrap().clone());
    (address.to_string(), answers)
}

/// What it answers every path while it serves `models`: each with a
/// context window of 32,768 tokens (`/v1/models`), one request at a time
/// (`/props`), and that it is PolyStrata (`/health`).
fn serving(models: &[&str]) -> String {
    let data: Vec<_> = models.iter().map(|id| serde_json::json!({ "id": id, "context_length": 32_768 })).collect();
    serde_json::json!({ "data": data, "total_slots": 1, "service": "strata" }).to_string()
}

fn gpu() -> AccountId {
    AccountId::new("gpu")
}

/// How box hosts `gpu`: two at once, nothing to start it.
fn two_slots() -> Hosting {
    Hosting::parse(Some(2), None, None, None).unwrap()
}

/// A window on box's Server alone, `gpu` added there, its home, with the
/// context window and hosting typed, and Settings › Accounts up with `gpu`
/// selected.
fn gpu_on_box<'a>(
    name: &str,
    context: Option<u32>,
    hosting: Hosting,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, Answers, &'a mut gpui::VisualTestContext) {
    let dir = scratch(name);
    let dial = ferrite_server::fixture_machine(dir.join("box"), Box::new(OnBox(Default::default()))).unwrap();
    let bridge = Arc::new(Bridge::new("box", dir.join("bridge.sock"), dial));
    let mut core = Cockpit::attach(ferrite_client::cockpit::Attach {
        saved_as: MachineKey(Some("me@box".into())),
        store: dir.join("window"),
        server: ferrite_client::cockpit::Endpoint::Machine(bridge),
        client: ferrite_core::protocol::Peer {
            name: name.into(),
            version: "0".into(),
        },
        renderer: None,
        browser: false,
        driven: false,
    });
    ferrite_core::doorbell::until("box did not attach", || {
        core.pump();
        matches!(core.server(core.first_machine()), Some(ServerState::Attached { .. }))
    });
    let (address, answers) = model_server(&["qwen4"]);
    let asked = core.connect_endpoint("gpu".into(), address, None, context, Some(hosting), None).unwrap();
    let kept = loop {
        core.pump();
        if let Ok(kept) = asked.try_recv() {
            break kept;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert!(kept.is_ok(), "box keeps gpu: {kept:?}");
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    until(cx, |cx| view.read_with(cx, |view, cx| view.cockpit.read(cx).endpoints().first().is_some_and(|gpu| gpu.home.is_some())));
    // Settings' views read the window as their source: each is updated
    // outside the window's own lease.
    let settings = view.update(cx, |view, cx| view.show_settings(cx));
    settings.update(cx, |settings, cx| settings.show(PageKey::Accounts, cx));
    let accounts = settings.read_with(cx, |settings, _| settings.accounts().clone());
    accounts.update(cx, |accounts, cx| accounts.select_endpoint(gpu(), cx));
    tick(cx);
    (view, answers, cx)
}

/// Settings › Accounts as it draws now, while Settings is up.
fn accounts_page(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<AccountsPage> {
    let accounts = view.read_with(cx, |view, cx| {
        let sheet = view.settings_sheet(cx)?;
        let settings = sheet.read(cx);
        (settings.page() == PageKey::Accounts).then(|| settings.accounts().clone())
    })?;
    Some(accounts.update(cx, |accounts, cx| accounts.page(cx)))
}

/// Press the selected server's `⋯` item `id`, as the operator does.
fn press(view: &Entity<CockpitView>, id: &str, cx: &mut gpui::VisualTestContext) {
    let page = accounts_page(view, cx).expect("Settings › Accounts is up");
    let detail = page.detail.expect("a server is selected");
    assert_eq!(detail.name.as_ref(), "gpu");
    let AccountMenu::Actions(actions) = detail.menu else {
        panic!("its menu offers its acts");
    };
    let action = actions.into_iter().find(|action| action.id.as_ref() == id).expect(id);
    cx.update(|window, cx| (action.act)(window, cx));
    tick(cx);
}

/// What the selected server's detail says of its models: them, whether a
/// Refresh runs, and why the last was refused.
fn models(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<(Vec<String>, bool, Option<String>)> {
    match accounts_page(view, cx)?.detail?.body {
        DetailBody::Endpoint {
            models,
            refreshing,
            refused,
            ..
        } => Some((models.iter().map(|model| model.to_string()).collect(), refreshing, refused.map(|said| said.to_string()))),
        _ => None,
    }
}

/// When `gpu`'s record last changed.
fn changed(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<i64> {
    view.read_with(cx, |view, cx| view.cockpit.read(cx).account_set().record(&gpu()).map(|record| record.changed_ms))
}

/// Edit puts the sheet up filled in as box keeps `gpu`: Save, nothing
/// typed, changes `gpu` on box, its context window and slots kept, not a
/// second add of its name; then Settings › Accounts is back, `gpu`
/// selected.
#[gpui::test]
fn edit_opens_filled_and_save_changes_that_server(cx: &mut TestAppContext) {
    let (view, _answers, cx) = gpu_on_box("server-edit", Some(65_536), two_slots(), cx);
    let before = changed(&view, cx).expect("gpu is held");

    press(&view, "endpoint-edit", cx);
    assert!(view.read_with(cx, |view, cx| view.sheets.read(cx).endpoint().is_some()), "the sheet is up");
    click(cx, "endpoint-save");
    until(cx, |cx| changed(&view, cx).is_some_and(|now| now > before));
    until(cx, |cx| accounts_page(&view, cx).is_some_and(|page| page.detail.is_some_and(|detail| detail.name.as_ref() == "gpu")));

    view.read_with(cx, |view, cx| {
        let servers = view.cockpit.read(cx).endpoints();
        assert_eq!(servers.len(), 1, "one server, changed in place");
        assert_eq!(servers[0].endpoint.context, Some(65_536), "its context window, as filled in");
        assert_eq!(servers[0].home.as_ref().map(|home| &home.hosting), Some(&two_slots()), "its slots, as filled in");
        assert!(view.sheets.read(cx).endpoint().is_none(), "the sheet went");
    });
}

/// A server added with nothing typed, whose own context window and slots
/// its home heard, opens Edit with those lines empty and folded away:
/// Save keeps nothing typed, and what the server said stays its own.
#[gpui::test]
fn edit_leaves_what_the_server_said_untyped(cx: &mut TestAppContext) {
    let (view, _answers, cx) = gpu_on_box("server-edit-reported", None, Hosting::default(), cx);
    let reported = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.cockpit.read(cx).endpoints()[0].home.as_ref().map(|home| home.reported))
    };
    let said = ferrite_core::endpoint::Reported {
        kind: Some(ferrite_core::endpoint::Kind::PolyStrata),
        context: Some(32_768),
        slots: std::num::NonZeroU32::new(1),
        unloads: true,
    };
    until(cx, |cx| reported(&view, cx) == Some(said));
    let before = changed(&view, cx).expect("gpu is held");

    press(&view, "endpoint-edit", cx);
    assert!(!ferrite_ui::testing::shows(cx, "endpoint-options-fields"), "nothing typed, folded away");
    click(cx, "endpoint-save");
    until(cx, |cx| changed(&view, cx).is_some_and(|now| now > before));

    view.read_with(cx, |view, cx| {
        let servers = view.cockpit.read(cx).endpoints();
        assert_eq!(servers[0].endpoint.context, None, "no context window typed");
        assert_eq!(servers[0].home.as_ref().map(|home| &home.hosting), Some(&Hosting::default()), "no slots typed");
    });
    assert_eq!(reported(&view, cx), Some(said), "what it said, still its own");
}

/// The selected server's "Free the GPU when idle", when its card has one.
fn frees(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<ferrite_ui::frame::settings::Frees> {
    match accounts_page(view, cx)?.detail?.body {
        DetailBody::Endpoint { frees, .. } => frees,
        _ => None,
    }
}

/// How box hosts `gpu`, as the window last heard.
fn hosted(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<Hosting> {
    view.read_with(cx, |view, cx| view.cockpit.read(cx).endpoints()[0].home.as_ref().map(|home| home.hosting.clone()))
}

/// A server box can unload has "Free the GPU when idle" on its card: one
/// flip has box free its GPU after ten idle minutes, its slots kept, and
/// the next has nothing rest it.
#[gpui::test]
fn the_switch_frees_the_gpu_on_the_servers_home(cx: &mut TestAppContext) {
    let (view, _answers, cx) = gpu_on_box("server-frees", None, two_slots(), cx);
    until(cx, |cx| frees(&view, cx).is_some());
    let flip = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        let frees = frees(view, cx).expect("box can unload gpu");
        cx.update(|window, cx| (frees.toggle.act)(window, cx));
        tick(cx);
        frees.on
    };
    assert!(!flip(&view, cx), "off at first");
    until(cx, |cx| hosted(&view, cx) == Hosting::unloading(Some(2), Some(10)).ok());
    until(cx, |cx| frees(&view, cx).is_some_and(|frees| frees.on && frees.toggle.enabled));

    assert!(flip(&view, cx), "on");
    until(cx, |cx| hosted(&view, cx) == Some(two_slots()));
}

/// A Refresh box's model server refuses says why on the page; one it
/// answers lists what it serves now.
#[gpui::test]
fn a_refresh_tells_the_page_how_it_went(cx: &mut TestAppContext) {
    let (view, answers, cx) = gpu_on_box("server-refresh", Some(65_536), two_slots(), cx);
    assert_eq!(models(&view, cx).map(|(models, ..)| models), Some(vec!["qwen4".to_string()]));

    *answers.lock().unwrap() = (401, "{}".into());
    press(&view, "endpoint-refresh", cx);
    until(cx, |cx| models(&view, cx).is_some_and(|(_, refreshing, _)| !refreshing));
    let (_, _, refused) = models(&view, cx).unwrap();
    assert!(refused.as_deref().is_some_and(|said| said.contains("refused the key (401)")), "{refused:?}");

    *answers.lock().unwrap() = (200, serving(&["qwen4", "qwen5"]));
    press(&view, "endpoint-refresh", cx);
    until(cx, |cx| models(&view, cx).is_some_and(|(models, refreshing, _)| !refreshing && models.len() == 2));
    let (models, _, refused) = models(&view, cx).unwrap();
    assert_eq!(models, ["qwen4", "qwen5"]);
    assert_eq!(refused, None, "done, nothing to say");
}

//! Picking a provider, a model and an effort.
#[allow(unused_imports)]
use super::*;
use crate::cockpit::model_picker::{ModelPickerView, Picked, Tab};
use ferrite_ui::provider::Origin;

#[gpui::test]
fn draft_commands_arrive_before_first_send_and_follow_provider_changes(cx: &mut TestAppContext) {
    let fake = Fake::default();
    let (tx, rx) = ferrite_core::doorbell::channel();
    *fake.command_discovery.borrow_mut() = Some(rx);
    let core = Cockpit::new(
        Store::open(scratch("draft-commands")).unwrap(),
        Box::new(fake.clone()),
    );
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    cx.simulate_input("Please use /code");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.popover(cx).unwrap().rows[0].name.as_ref(),
            "Searching workspace skills..."
        );
    });
    tx.send(Ok(menu_commands())).unwrap();
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.popover(cx).unwrap().rows[0].name.as_ref(),
            "code-review"
        );
        assert!(view.panes[0].read(cx).draft().is_some());
    });
    assert!(
        fake.spawned.borrow().is_empty(),
        "metadata creates no Session"
    );
    assert!(fake.sent.borrow().is_empty(), "metadata sends no prompt");
    assert_eq!(
        fake.command_requests.borrow().len(),
        1,
        "typing reuses the in-flight request"
    );

    let (next_tx, next_rx) = ferrite_core::doorbell::channel();
    *fake.command_discovery.borrow_mut() = Some(next_rx);
    view.update(cx, |view, cx| {
        view.panes[0]
            .update_draft(cx, |draft| {
                draft.binding.choose_provider(
                    ProviderChoice {
                        provider: Provider::Codex,
                        model: None,
                    },
                    &[],
                )
            })
            .unwrap();
        view.sync_menu(cx);
        assert_eq!(
            view.popover(cx).unwrap().rows[0].name.as_ref(),
            "Searching workspace skills..."
        );
    });
    next_tx
        .send(Ok(vec![ferrite_core::SessionCommand {
            name: "code-codex".into(),
            description: "Codex skill".into(),
            path: Some("/global/SKILL.md".into()),
            source: None,
        }]))
        .unwrap();
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.popover(cx).unwrap().rows[0].name.as_ref(),
            "code-codex"
        );
    });
    assert_eq!(fake.command_requests.borrow()[1].0, Provider::Codex);
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.panes[0].read(cx).composer.read(cx).text(),
            "Please use /code-codex "
        )
    });
    assert!(
        fake.spawned.borrow().is_empty(),
        "picking a skill still creates no Session"
    );
}

/// A draft's `$` menu reads the same listing as its `/` menu: typing on
/// after `$` asks the Provider once, and the skills it found stay listed.
/// The listing arriving while Settings is up opens no menu over it, and no
/// key picks from one; the first edit once the sheet goes opens it.
#[gpui::test]
fn a_drafts_skill_menu_asks_for_its_commands_once(cx: &mut TestAppContext) {
    let fake = Fake::default();
    let (tx, rx) = ferrite_core::doorbell::channel();
    *fake.command_discovery.borrow_mut() = Some(rx);
    let core = Cockpit::new(
        Store::open(scratch("draft-skills-once")).unwrap(),
        Box::new(fake.clone()),
    );
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    let rows = |cx: &mut gpui::VisualTestContext| -> Vec<String> {
        view.read_with(cx, |view, cx| {
            view.popover(cx)
                .map(|open| open.rows.iter().map(|row| row.row.name.to_string()).collect())
                .unwrap_or_default()
        })
    };
    cx.simulate_input("$");
    cx.run_until_parked();
    assert_eq!(rows(cx), ["Searching workspace skills..."]);
    cx.dispatch_action(OpenSettings);
    tick(cx);
    assert!(view.read_with(cx, |view, cx| view.settings_sheet(cx).is_some()), "Settings is up");
    tx.send(Ok(vec![ferrite_core::SessionCommand {
        name: "grill-me".into(),
        description: "A relentless interview".into(),
        path: None,
        source: Some(ferrite_core::CommandSource::Skill),
    }]))
    .unwrap();
    tick(cx);
    assert!(rows(cx).is_empty(), "the listing opened nothing under Settings: {:?}", rows(cx));
    assert!(cx.debug_bounds("composer-menu-rows").is_none(), "no menu is drawn over Settings");
    cx.dispatch_action(MenuPick);
    tick(cx);
    assert_eq!(composer_text(&view, cx), "$", "no key picks from a menu under the sheet");
    view.update(cx, |view, cx| view.hide_sheet(cx));
    tick(cx);
    cx.simulate_input("gri");
    tick(cx);
    assert_eq!(
        fake.command_requests.borrow().len(),
        1,
        "typing after `$` asks no more"
    );
    assert_eq!(rows(cx), ["grill-me"], "the skills stay listed");
}

#[gpui::test]
fn draft_command_discovery_discards_old_workspace_replies_and_shows_failures(
    cx: &mut TestAppContext,
) {
    let fake = Fake::default();
    let (old_tx, old_rx) = ferrite_core::doorbell::channel();
    *fake.command_discovery.borrow_mut() = Some(old_rx);
    let core = Cockpit::new(
        Store::open(scratch("draft-command-scopes")).unwrap(),
        Box::new(fake.clone()),
    );
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    cx.simulate_input("/code");
    cx.run_until_parked();

    let elsewhere = scratch("draft-command-new-project");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let (tx, rx) = ferrite_core::doorbell::channel();
    *fake.command_discovery.borrow_mut() = Some(rx);
    view.update(cx, |view, cx| {
        view.aim_launch(&elsewhere, cx);
        view.sync_menu(cx);
    });
    assert!(
        old_tx.send(Ok(menu_commands())).is_err(),
        "the old workspace request was discarded"
    );
    assert_eq!(
        fake.command_requests.borrow()[1].1,
        ferrite_core::git_read::canonical(&elsewhere)
    );
    tx.send(Err(std::io::Error::other("provider unavailable")))
        .unwrap();
    tick(cx);
    view.read_with(cx, |view, cx| {
        let row = &view.popover(cx).unwrap().rows[0];
        assert_eq!(row.name.as_ref(), "Could not load commands");
        assert_eq!(row.detail.as_ref(), "provider unavailable");
        assert!(row.consequence_is_inert());
    });
    assert!(fake.spawned.borrow().is_empty());
}

/// A Server from before `list_commands` refuses it as unsupported: the
/// menu says to update it, and nothing lists in its place.
#[gpui::test]
fn a_server_that_cannot_list_commands_says_to_update_it(cx: &mut TestAppContext) {
    let fake = Fake::default();
    let (tx, rx) = ferrite_core::doorbell::channel();
    *fake.command_discovery.borrow_mut() = Some(rx);
    let core = Cockpit::new(
        Store::open(scratch("draft-commands-older")).unwrap(),
        Box::new(fake.clone()),
    );
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    cx.simulate_input("/code");
    cx.run_until_parked();
    tx.send(Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "this server does not know that",
    )))
    .unwrap();
    tick(cx);
    view.read_with(cx, |view, cx| {
        let row = &view.popover(cx).unwrap().rows[0];
        assert_eq!(row.name.as_ref(), "Could not load commands");
        assert_eq!(row.detail.as_ref(), "update ferrited on this computer");
    });
}

#[gpui::test]
fn discovery_updates_an_open_draft_picker_without_starting_a_session(cx: &mut TestAppContext) {
    let fake = Fake::default();
    let (tx, rx) = ferrite_core::doorbell::channel();
    *fake.model_discovery.borrow_mut() = Some(rx);
    let core = Cockpit::new(
        Store::open(scratch("discovered-models")).unwrap(),
        Box::new(fake.clone()),
    );
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    view.update(cx, |view, cx| {
        view.open_band_menu(pane::BandChip::Provider, cx)
    });
    let models = vec![ferrite_core::ModelInfo {
        value: "gpt-future-model".into(),
        display: "Future Model".into(),
        detail: "Discovered, never bundled".into(),
        resolved: None,
        efforts: vec!["medium".into(), "ultra".into()],
        default_effort: Some("medium".into()),
        endpoint: None,
    }];
    tx.send((Provider::Codex, models.clone())).unwrap();
    tick(cx);
    let index = view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).model_catalog(view.cockpit.read(cx).first_machine(), Provider::Codex), models);
        picker(view, cx)
            .rows
            .iter()
            .position(|row| row.name.as_ref() == "Future Model")
            .expect("the open picker updates when discovery arrives")
    });
    assert!(
        fake.spawned.borrow().is_empty(),
        "discovery creates no Session"
    );
    view.update(cx, |view, cx| view.pick_in_model_picker(Picked::Model(index), cx));
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.panes[0]
                .read(cx).draft()
                .unwrap()
                .binding
                .provider()
                .model
                .as_deref(),
            Some("gpt-future-model")
        );
        assert!(view.cockpit.read(cx).threads().is_empty());
    });
    assert!(
        fake.spawned.borrow().is_empty(),
        "choosing a model creates no Session"
    );
    tx.send((Provider::Codex, Vec::new())).unwrap();
    drop(tx);
    tick(cx);
    view.update(cx, |view, cx| {
        assert_eq!(
            view.cockpit.read(cx).model_catalog(view.cockpit.read(cx).first_machine(), Provider::Codex),
            models,
            "an empty discovery keeps the last usable menu"
        );
        view.close_popup(cx);
        view.show_settings(cx);
        cx.notify();
    });
    tick(cx);
    ferrite_ui::testing::reach_setting(cx, "settings-codex-model");
    let choice = cx.debug_bounds("settings-codex-model").unwrap().center();
    cx.simulate_click(choice, gpui::Modifiers::none());
    cx.run_until_parked();
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.prefs.settings.codex_model.as_deref(),
            Some("gpt-future-model")
        );
    });
    let choice = cx.debug_bounds("settings-codex-model").unwrap().center();
    cx.simulate_click(choice, gpui::Modifiers::none());
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.prefs.settings.codex_model, None,
            "CLI default is an explicit reversible choice"
        );
    });
}

/// The open model picker, read.
fn picker<'a>(view: &CockpitView, cx: &'a gpui::App) -> &'a ModelPickerView {
    view.model_picker_view(cx).expect("the model picker is open")
}

/// The names the picker lists now, in order.
fn listed(view: &CockpitView, cx: &gpui::App) -> Vec<String> {
    let picker = picker(view, cx);
    picker
        .shown
        .iter()
        .map(|at| picker.rows[*at].name.to_string())
        .collect()
}

fn announce(fake: &Fake, stream: usize, models: Vec<ferrite_core::ModelInfo>) {
    fake.streams.borrow()[stream]
        .send(SessionEvent::Models { models })
        .unwrap();
}

fn model(value: &str, display: &str, efforts: &[&str]) -> ferrite_core::ModelInfo {
    ferrite_core::ModelInfo {
        value: value.into(),
        display: display.into(),
        detail: String::new(),
        resolved: None,
        efforts: efforts.iter().map(|effort| effort.to_string()).collect(),
        default_effort: None,
        endpoint: None,
    }
}

/// #25 AC: the keyboard-only path. `/model` lists the local provider row on
/// top; ↵ opens the picker on the Thread's Provider, the ✓ on its
/// default, every row a model under the name people say; Codex's tab
/// lists its catalogue and ↵ picks its first: Ferrite's own act, the
/// Session replaced on the spot, nothing landing as prompt text, the
/// picker kept open in its Reasoning column (T3's docked picker).
#[gpui::test]
fn the_slash_provider_row_opens_the_picker_and_picks_codex(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("provider-pick", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());

    cx.simulate_input("/model");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    tick(cx);

    assert_eq!(
        composer_text(&view, cx),
        "",
        "the pick never lands as slash text"
    );
    view.read_with(cx, |view, cx| {
        let picker = picker(view, cx);
        assert_eq!(picker.tab, Tab::Origin(Origin::Provider(Provider::Claude)));
        let names = listed(view, cx);
        assert!(
            names
                .iter()
                .all(|name| !name.contains("claude-") && name != "Claude" && name != "Codex"),
            "models only, never a wire id or a section title: {names:?}"
        );
        assert!(picker.rows[picker.selected].active, "the cursor starts on the ✓");
    });
    view.update(cx, |view, cx| {
        let picker = view.model_picker().unwrap().view.clone();
        picker.update(cx, |picker, cx| picker.show_tab(Tab::Origin(Origin::Provider(Provider::Codex)), cx))
    });
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);

    view.read_with(cx, |view, cx| {
        let picker = picker(view, cx);
        assert_eq!(picker.column, Column::Reasoning, "the keyboard moves to the column");
        assert_eq!(
            view.cockpit.read(cx).thread(thread).map(|open| open.provider()),
            Some(Provider::Codex)
        );
        let transcript = view.cockpit.read(cx).thread(thread).unwrap().transcript();
        assert!(transcript.blocks().is_empty());
        assert!(!view.cockpit.read(cx).thread(thread).is_some_and(|open| open.busy()));
    });
    let spawned = fake.spawned.borrow().last().unwrap().clone();
    assert_eq!(spawned.provider, Provider::Codex, "the choice drives the spawn");
    assert_eq!(
        spawned.model.as_deref(),
        Some(
            ferrite_core::models::fallback(Provider::Codex)[0]
                .value
                .as_str()
        ),
        "the first Codex row is its first catalog model"
    );
}

/// #25: announced models replace the catalogue for their Provider and a
/// pick re-aims the model without touching the provider; the fresh
/// Session's own announcement then lists them again with the ✓ on the
/// standing choice.
#[gpui::test]
fn announced_models_ride_the_picker_and_a_pick_reaims_the_model(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("provider-models", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    fake.streams.borrow()[0]
        .send(SessionEvent::Models {
            models: vec!["sonnet".into(), "opus".into()],
        })
        .unwrap();
    tick(cx);

    view.update(cx, |view, cx| view.open_provider_picker(thread, cx));
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(listed(view, cx), ["Sonnet", "Opus"]);
        let picker = picker(view, cx);
        assert_eq!(
            picker.selected, picker.shown[0],
            "no choice yet: the cursor starts on the first model"
        );
    });

    cx.simulate_keystrokes("down enter");
    tick(cx);

    assert_eq!(
        fake.spawned.borrow().last().unwrap(),
        &ProviderChoice {
            provider: Provider::Claude,
            model: Some("opus".into()),
        },
        "the model rides the spawn; the provider stands"
    );
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).thread(thread).and_then(|open| open.model()), Some("opus"));
    });

    fake.streams
        .borrow()
        .last()
        .unwrap()
        .send(SessionEvent::Models {
            models: vec!["sonnet".into(), "opus".into()],
        })
        .unwrap();
    tick(cx);
    view.read_with(cx, |view, cx| {
        let picker = picker(view, cx);
        let opus = picker.shown[1];
        assert!(picker.rows[opus].active, "✓ on the standing model choice");
        assert!(!picker.rows[picker.shown[0]].active);
        assert_eq!(picker.selected, opus, "and the cursor there");
    });
}

#[gpui::test]
fn a_draft_inherits_the_focused_provider_model_and_only_announced_models(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("draft-provider-choice", 2);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    fake.streams.borrow()[1]
        .send(SessionEvent::Models {
            models: vec!["sonnet".into(), "sonnet".into()],
        })
        .unwrap();
    tick(cx);
    view.update(cx, |view, cx| {
        view.cockpit
            .update(cx, |cockpit, _| cockpit.set_provider(
                thread,
                ProviderChoice {
                    provider: Provider::Claude,
                    model: Some("opus".into()),
                },
            ).now())
            .unwrap();
        view.open_draft(DraftTarget::Main, cx);
        view.open_band_menu(pane::BandChip::Provider, cx);
    });

    view.update(cx, |view, cx| {
        let draft = view.panes[view.focused(cx)].read(cx).draft().unwrap();
        assert_eq!(draft.binding.provider().model.as_deref(), Some("opus"));
        // Announced once (deduplicated), the standing choice appended
        // where the list did not name it.
        assert_eq!(listed(view, cx), ["Sonnet", "Opus"]);
        let picker = picker(view, cx);
        let opus = picker.shown[1];
        assert!(picker.rows[opus].active, "✓ on the inherited choice");
        assert_eq!(picker.selected, opus);
        view.pick_in_model_picker(Picked::Model(opus), cx);
        assert_eq!(
            view.panes[view.focused(cx)]
                .read(cx).draft()
                .unwrap()
                .binding
                .provider()
                .model
                .as_deref(),
            Some("opus")
        );
    });
}

/// The first prompt fixes the Provider, never the model: the picker
/// still opens, the other Provider's models stay live and say a pick
/// there is a handover, and the Composer's control stays in every Pane.
#[gpui::test]
fn the_first_prompt_fixes_the_provider_but_the_model_picker_stays_open(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("provider-lock-ui", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let chip: &'static str = Box::leak(format!("model-picker-{}", thread.thread().get()).into_boxed_str());
    assert!(cx.debug_bounds(chip).is_some(), "pre-lock the Composer offers the control");

    cx.simulate_input("hello");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    view.update(cx, |view, cx| {
        view.open_provider_picker(thread, cx);
        let picker = view.model_picker().unwrap().view.clone();
        picker.update(cx, |picker, cx| picker.show_tab(Tab::Origin(Origin::Provider(Provider::Codex)), cx));
    });
    tick(cx);
    assert!(
        cx.debug_bounds("model-picker-row-0").is_some(),
        "the other Provider's models are listed"
    );
    view.update(cx, |view, cx| {
        let picker = picker(view, cx);
        assert!(picker.rows.iter().all(|row| !row.inert), "every model stays live");
    });
    assert!(cx.debug_bounds(chip).is_some(), "and the control itself stays");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // The `/model` row stays live and opens the same picker.
    cx.simulate_input("/model");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let row = &view.popover(cx).expect("open").rows[0];
        assert_eq!(row.name.as_ref(), "model");
        assert!(!row.inert);
        assert_eq!(row.detail.as_ref(), "Switch model or hand over to the other provider");
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.model_picker().is_some(), "the picker opened");
    });
    assert_eq!(composer_text(&view, cx), "", "the pick never lands as slash text");
}

/// Escape in an open picker closes the picker: the agent at work keeps
/// working, and the next Escape stops it.
#[gpui::test]
fn escape_in_an_open_picker_never_interrupts_the_agent(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("picker-escape", 1);
    let _ = core.send(core.threads()[0], "keep working".into());
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    cx.simulate_input("/model");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    tick(cx);
    view.read_with(cx, |view, _| assert!(view.model_picker().is_some(), "the picker opened"));

    cx.simulate_keystrokes("escape");
    tick(cx);
    assert_eq!(*fake.interrupts.borrow(), 0, "Escape only closes the picker");
    view.read_with(cx, |view, _| assert!(view.model_picker().is_none()));
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert_eq!(*fake.interrupts.borrow(), 1, "the Composer's Escape stops it");
}

/// #25 regression: reopening the picker with a standing model choice
/// and pressing bare ↵ changes nothing: the current provider's row
/// carries the choice, so the re-pick is a true no-op — no teardown, no
/// respawn, the model kept.
#[gpui::test]
fn reopening_the_picker_and_pressing_enter_keeps_the_standing_choice(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("provider-reopen-noop", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    fake.streams.borrow()[0]
        .send(SessionEvent::Models {
            models: vec!["sonnet".into(), "opus".into()],
        })
        .unwrap();
    tick(cx);

    view.update(cx, |view, cx| view.open_provider_picker(thread, cx));
    tick(cx);
    cx.simulate_keystrokes("down enter escape");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).thread(thread).and_then(|open| open.model()), Some("opus"));
    });
    let spawns = fake.streams.borrow().len();

    view.update(cx, |view, cx| view.open_provider_picker(thread, cx));
    tick(cx);
    view.read_with(cx, |view, cx| {
        let picker = picker(view, cx);
        let standing = picker.rows.iter().position(|row| row.active).expect("✓ on the choice");
        assert_eq!(
            picker.rows[standing].name.as_ref(),
            "Opus",
            "the learned provider label survives the Session replacement"
        );
        assert_eq!(picker.selected, standing);
    });
    cx.simulate_keystrokes("enter");
    tick(cx);

    assert_eq!(
        fake.streams.borrow().len(),
        spawns,
        "a re-pick of the standing choice must not respawn"
    );
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cockpit.read(cx).thread(thread).and_then(|open| open.model()),
            Some("opus"),
            "the model stands"
        );
    });
}

/// The Reasoning column lists the ladder the model announces, the ✓ on
/// the level in force and `Default` on the one a Thread starts on; ↑/↓
/// move in it, ↵ picks — the Thread re-aimed, the picker still open — and
/// ← goes back to the list.
#[gpui::test]
fn the_reasoning_column_takes_the_arrows_and_left_returns_to_search(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("effort-column", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    announce(&fake, 0, vec![model("sonnet", "Sonnet 5", &["low", "medium", "high"])]);
    tick(cx);
    view.update(cx, |view, cx| {
        view.cockpit.update(cx, |cockpit, _| cockpit.set_model(thread, Some("sonnet".into())).now().unwrap());
        view.open_effort_picker(thread, cx);
    });
    tick(cx);
    let rungs = |view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let picker = picker(view, cx);
            (
                picker.column,
                picker.effort_cursor,
                picker
                    .efforts
                    .iter()
                    .map(|rung| rung.name.to_string())
                    .collect::<Vec<_>>(),
            )
        })
    };
    let (column, start, names) = rungs(&view, cx);
    assert_eq!(column, Column::Reasoning);
    assert_eq!(names, ["Low", "Medium", "High"]);
    assert!(cx.debug_bounds("model-picker-effort-2").is_some(), "every rung is drawn");
    cx.simulate_keystrokes("up up up");
    tick(cx);
    assert_eq!(rungs(&view, cx).1, 0, "↑ climbs to the top and holds");
    cx.simulate_keystrokes("down down down");
    tick(cx);
    assert_eq!(rungs(&view, cx).1, 2, "↓ walks down and holds at the foot");
    let _ = start;
    cx.simulate_keystrokes("enter");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).thread(thread).unwrap().effort(), Some("high"));
        let picker = picker(view, cx);
        assert!(picker.efforts[2].active, "the ✓ follows the pick");
    });
    cx.simulate_keystrokes("left");
    tick(cx);
    assert_eq!(rungs(&view, cx).0, Column::List, "← goes back to the list");
}

/// ⌘1…⌘N pick the Nth listed model (T3's `modelPicker.jump.N`), each row
/// wearing its key; a search re-numbers what it lists.
#[gpui::test]
fn command_digits_jump_to_the_listed_models(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("picker-jumps", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    announce(
        &fake,
        0,
        vec![
            model("sonnet", "Sonnet 5", &[]),
            model("opus", "Opus 5.5", &[]),
            model("haiku", "Haiku 4.5", &[]),
        ],
    );
    tick(cx);
    view.update(cx, |view, cx| view.open_provider_picker(thread, cx));
    tick(cx);
    assert!(cx.debug_bounds("model-picker-row-2").is_some());
    cx.simulate_keystrokes("cmd-2");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).thread(thread).and_then(|open| open.model()), Some("opus"));
        assert!(view.model_picker().is_some(), "the docked picker stays open");
    });
    cx.simulate_input("hai");
    tick(cx);
    view.read_with(cx, |view, cx| assert_eq!(listed(view, cx)[0], "Haiku 4.5"));
    cx.simulate_keystrokes("cmd-1");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).thread(thread).and_then(|open| open.model()), Some("haiku"));
    });
}

/// One popover at the prototype's size in every state: the search line
/// over the rail, the list and the Reasoning column, rows `ROW` high;
/// switching tabs or searching never resizes it. A search hides the rail
/// and ranks every Provider's models together.
#[gpui::test]
fn the_model_picker_is_one_popover_of_one_size(cx: &mut TestAppContext) {
    use ferrite_ui::theme::{MODEL_PICKER_RAIL_W, MODEL_PICKER_W, REASONING_W, ROW};
    let (core, _fake) = cockpit("picker-height", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    view.update(cx, |view, cx| view.open_provider_picker(thread, cx));
    tick(cx);
    let whole = cx.debug_bounds("model-picker").expect("the picker");
    assert_eq!(whole.size.width, px(MODEL_PICKER_W));
    let rail = cx.debug_bounds("model-picker-rail").expect("the rail");
    assert_eq!(rail.size.width, px(MODEL_PICKER_RAIL_W));
    let column = cx.debug_bounds("model-picker-reasoning").expect("the column");
    assert_eq!(column.size.width, px(REASONING_W));
    assert_eq!(rail.size.height, column.size.height, "the columns stand one height");
    let row = cx.debug_bounds("model-picker-row-0").expect("a model row");
    assert_eq!(row.size.height, px(ROW));

    let codex = cx.debug_bounds("model-picker-rail-codex").unwrap();
    cx.simulate_click(codex.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(picker(view, cx).tab, Tab::Origin(Origin::Provider(Provider::Codex)))
    });
    assert_eq!(cx.debug_bounds("model-picker").unwrap(), whole, "a tab never resizes it");

    cx.simulate_input("gpt");
    tick(cx);
    assert!(cx.debug_bounds("model-picker-rail").is_none(), "a search hides the rail");
    assert_eq!(
        cx.debug_bounds("model-picker").unwrap().size,
        whole.size,
        "nor does a search"
    );
    view.read_with(cx, |view, cx| {
        let names = listed(view, cx);
        assert!(!names.is_empty() && names.iter().all(|name| name.starts_with("GPT")), "{names:?}");
    });
    cx.simulate_input("zzzz");
    tick(cx);
    assert!(cx.debug_bounds("model-picker-row-0").is_none(), "nothing matches");
    assert_eq!(cx.debug_bounds("model-picker").unwrap().size, whole.size);
}

/// A star puts a model in Favourites, saved at once: the next picker,
/// in the next launch too, opens on Favourites listing it.
#[gpui::test]
fn favourites_persist_and_open_the_picker(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("picker-favourites", 1);
    let thread = core.threads()[0];
    let dir = scratch("picker-favourites-prefs");
    std::fs::create_dir_all(&dir).unwrap();
    let prefs = Preferences {
        dir: dir.clone(),
        ..Preferences::ephemeral()
    };
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| {
        CockpitView::new_with_settings(core, Provider::Claude, prefs, cx)
    });
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    view.update(cx, |view, cx| view.open_provider_picker(thread, cx));
    tick(cx);
    let (starred, name) = view.read_with(cx, |view, cx| {
        let picker = picker(view, cx);
        assert_eq!(picker.tab, Tab::Origin(Origin::Provider(Provider::Claude)), "nothing starred yet");
        let at = picker.shown[0];
        (at, picker.rows[at].name.to_string())
    });
    let star = cx.debug_bounds("model-picker-star-0").expect("every row has its star");
    cx.simulate_click(star.center(), gpui::Modifiers::none());
    tick(cx);
    let saved = ferrite_core::settings::Settings::load(&dir).unwrap();
    assert_eq!(saved.favourite_models.len(), 1, "saved at once");
    view.update(cx, |view, cx| {
        assert!(view.model_picker().is_some(), "the star is not a pick");
        view.close_popup(cx);
        view.open_provider_picker(thread, cx);
        assert_eq!(picker(view, cx).tab, Tab::Favourites);
        assert_eq!(listed(view, cx), [name.clone()]);
        let _ = starred;
    });
}

/// A Provider whose CLI is missing stands dimmed on the rail, its tooltip
/// the reason, and its button does nothing.
#[gpui::test]
fn a_provider_that_cannot_serve_is_dimmed_on_the_rail(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("picker-unavailable", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    view.update(cx, |view, cx| {
        view.cli_updates.checked(
            Provider::Codex,
            Ok(ferrite_core::cli_update::Status::Missing),
            true,
        );
        view.open_provider_picker(thread, cx);
    });
    tick(cx);
    let codex = cx.debug_bounds("model-picker-rail-codex").expect("still on the rail");
    view.read_with(cx, |view, cx| {
        let picker = picker(view, cx);
        assert_eq!(
            picker.unavailable,
            [(Provider::Codex, SharedString::from("Codex CLI is not installed"))],
            "its reason, its tooltip"
        );
    });
    cx.simulate_click(codex.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(picker(view, cx).tab, Tab::Origin(Origin::Provider(Provider::Claude)), "a dead button");
    });
}

/// Claude's catalog with two self-hosted servers' models after its own.
fn claude_and_two_servers() -> Vec<ferrite_core::ModelInfo> {
    let server = |name: &str, models: &[&str]| {
        let name = ferrite_core::endpoint::EndpointName::parse(name).unwrap();
        let models: Vec<String> = models.iter().map(|model| model.to_string()).collect();
        ferrite_core::endpoint::rows(&name, &models)
    };
    let mut models = vec![model("sonnet", "Sonnet 5", &["low", "high"]), model("opus", "Opus 5.5", &["low", "high"])];
    models.extend(server("gpu", &["qwen3-coder-30b", "llama-4-scout"]));
    models.extend(server("studio", &["deepseek-v4"]));
    models
}

/// The tab, row by row: each row's name and detail.
fn listed_with_detail(view: &CockpitView, cx: &gpui::App) -> Vec<(String, String)> {
    let picker = picker(view, cx);
    let rows = picker.shown.iter().map(|at| &picker.rows[*at]);
    rows.map(|row| (row.name.to_string(), row.detail.to_string())).collect()
}

/// Self-hosted stands on the rail only once a server serves a model: its
/// tab lists every server's models by the id each server knows them by,
/// under a title row with the server's name, the server's name the row's
/// detail; Claude's tab keeps Claude's own; a search, which has no title
/// rows, finds a served model by its server's name too.
#[gpui::test]
fn served_models_have_a_tab_of_their_own(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("picker-self-hosted", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    view.update(cx, |view, cx| view.open_provider_picker(thread, cx));
    tick(cx);
    assert!(cx.debug_bounds("model-picker-rail-self-hosted").is_none(), "no server serves yet");
    view.update(cx, |view, cx| view.close_popup(cx));

    announce(&fake, 0, claude_and_two_servers());
    tick(cx);
    view.update(cx, |view, cx| view.open_provider_picker(thread, cx));
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(picker(view, cx).tab, Tab::Origin(Origin::Provider(Provider::Claude)));
        assert_eq!(listed(view, cx), ["Sonnet 5", "Opus 5.5"], "Claude's tab, Claude's own");
    });
    let tab = cx.debug_bounds("model-picker-rail-self-hosted").expect("the servers' tab");
    cx.simulate_click(tab.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(picker(view, cx).tab, Tab::Origin(Origin::SelfHosted));
        assert_eq!(
            listed_with_detail(view, cx),
            [
                ("qwen3-coder-30b".into(), "gpu".into()),
                ("llama-4-scout".into(), "gpu".into()),
                ("deepseek-v4".into(), "studio".into()),
            ]
        );
    });
    let top = |cx: &mut gpui::VisualTestContext, selector: &'static str| cx.debug_bounds(selector).expect(selector).top();
    let order = [
        top(cx, "model-picker-server-gpu"),
        top(cx, "model-picker-row-0"),
        top(cx, "model-picker-row-1"),
        top(cx, "model-picker-server-studio"),
        top(cx, "model-picker-row-2"),
    ];
    assert!(order.is_sorted(), "each server over its models: {order:?}");

    cx.simulate_input("studio");
    tick(cx);
    view.read_with(cx, |view, cx| assert_eq!(listed(view, cx), ["deepseek-v4"], "found by its server"));
    assert!(cx.debug_bounds("model-picker-server-studio").is_none(), "a search has no title rows");
    let detail = view.read_with(cx, |view, cx| listed_with_detail(view, cx));
    assert_eq!(detail, [("deepseek-v4".into(), "studio".into())], "and still says which server");
}

/// A server's models stand together under its title, whatever order the
/// catalogue lists them in; a starred one first among its own.
#[gpui::test]
fn a_servers_models_stand_together_under_its_title(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("picker-server-titles", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let server = |name: &str, models: &[&str]| {
        let name = ferrite_core::endpoint::EndpointName::parse(name).unwrap();
        let models: Vec<String> = models.iter().map(|model| model.to_string()).collect();
        ferrite_core::endpoint::rows(&name, &models)
    };
    let mut models = server("gpu", &["qwen3-coder-30b"]);
    models.extend(server("studio", &["deepseek-v4"]));
    models.extend(server("gpu", &["llama-4-scout"]));
    announce(&fake, 0, models);
    tick(cx);
    view.update(cx, |view, cx| {
        view.change_settings(|settings| settings.toggle_favourite(Provider::Claude, "@gpu/llama-4-scout"), cx);
        view.open_provider_picker(thread, cx);
        let picker = view.model_picker().unwrap().view.clone();
        picker.update(cx, |picker, cx| picker.show_tab(Tab::Origin(Origin::SelfHosted), cx));
    });
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(listed(view, cx), ["llama-4-scout", "qwen3-coder-30b", "deepseek-v4"]);
    });
    let top = |cx: &mut gpui::VisualTestContext, selector: &'static str| cx.debug_bounds(selector).expect(selector).top();
    assert!(top(cx, "model-picker-row-1") < top(cx, "model-picker-server-studio"));
    assert!(top(cx, "model-picker-server-gpu") < top(cx, "model-picker-row-0"));
}

/// A served pick runs the model on its server, offers no effort, and the
/// next picker opens on Self-hosted. Once the first prompt fixed it, a
/// row of another server or of a subscription is a handover; its own
/// server's rows are not.
#[gpui::test]
fn a_served_model_opens_its_tab_and_hands_over_only_off_its_server(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("picker-served-pick", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    announce(&fake, 0, claude_and_two_servers());
    tick(cx);
    view.update(cx, |view, cx| {
        view.open_provider_picker(thread, cx);
        let picker = view.model_picker().unwrap().view.clone();
        picker.update(cx, |picker, cx| picker.show_tab(Tab::Origin(Origin::SelfHosted), cx));
    });
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);
    view.read_with(cx, |view, cx| {
        let model = view.cockpit.read(cx).thread(thread).and_then(|open| open.model().map(str::to_string));
        assert_eq!(model.as_deref(), Some("@gpu/qwen3-coder-30b"));
    });
    announce(&fake, fake.streams.borrow().len() - 1, claude_and_two_servers());
    view.update(cx, |view, cx| view.close_popup(cx));
    tick(cx);

    cx.simulate_input("hello");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.update(cx, |view, cx| view.open_provider_picker(thread, cx));
    tick(cx);
    view.read_with(cx, |view, cx| {
        let picker = picker(view, cx);
        assert_eq!(picker.tab, Tab::Origin(Origin::SelfHosted), "it opens where its model is");
        assert!(picker.efforts.is_empty(), "a served model takes no effort");
        let hands_over = |name: &str| {
            let row = picker.rows.iter().find(|row| row.name.as_ref() == name).expect(name);
            picker.hands_over(row)
        };
        assert!(hands_over("Sonnet 5") && hands_over("Opus 5.5"), "a subscription's model");
        assert!(!hands_over("qwen3-coder-30b") && !hands_over("llama-4-scout"), "its own server's");
        assert!(hands_over("deepseek-v4"), "another server's");
        let codex = picker.rows.iter().find(|row| row.name.starts_with("GPT")).expect("Codex's");
        assert!(picker.hands_over(codex));
    });
}

/// The picker open on Self-hosted, its one row the Thread's served model:
/// once the Thread leaves that server, the tab the rail no longer shows
/// gives way to Claude's, lit, the cursor on a row in view; and ↵ over a
/// list with nothing in it picks nothing.
#[gpui::test]
fn a_tab_off_the_rail_gives_way_to_claude_and_an_empty_list_picks_nothing(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("picker-served-gone", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    announce(&fake, 0, vec![model("sonnet", "Sonnet 5", &["low", "high"]), model("opus", "Opus 5.5", &["low", "high"])]);
    tick(cx);
    let set_model = |view: &Entity<CockpitView>, model: &str, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |view, cx| {
            let _ = view.cockpit.update(cx, |cockpit, _| cockpit.set_model(thread, Some(model.into())).now());
        });
        tick(cx);
    };
    let model_now = |view: &CockpitView, cx: &gpui::App| {
        view.cockpit.read(cx).thread(thread).and_then(|open| open.model().map(str::to_string))
    };
    set_model(&view, "@gpu/qwen4", cx);
    view.update(cx, |view, cx| view.open_provider_picker(thread, cx));
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(picker(view, cx).tab, Tab::Origin(Origin::SelfHosted), "it opens where its model is");
        assert_eq!(listed(view, cx), ["@gpu/qwen4"], "its one row, the model it is on");
    });

    set_model(&view, "opus", cx);
    view.update(cx, |view, cx| view.rebuild_model_picker(cx));
    tick(cx);
    view.read_with(cx, |view, cx| {
        let picker = picker(view, cx);
        assert_eq!(picker.tab, Tab::Origin(Origin::Provider(Provider::Claude)), "a tab the rail shows");
        assert!(picker.shown.contains(&picker.selected), "the cursor is on a row in view");
    });

    view.update(cx, |view, cx| {
        let picker = view.model_picker().unwrap().view.clone();
        picker.update(cx, |picker, cx| picker.show_tab(Tab::Favourites, cx));
    });
    tick(cx);
    view.read_with(cx, |view, cx| assert!(picker(view, cx).shown.is_empty(), "nothing is starred"));
    cx.simulate_keystrokes("enter");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(model_now(view, cx).as_deref(), Some("opus"), "nothing was picked");
        assert!(view.model_picker().is_some(), "the picker stays up");
    });
}

/// Claude lists its own `effort` command; Ferrite's row of that name
/// replaces it, so the menu shows one `/effort` and it opens the
/// picker. Typed out with a level, `/effort high` is honoured by the
/// cockpit itself and never sent as text; an unknown level is.
#[gpui::test]
fn ferrites_effort_row_replaces_the_providers_and_a_typed_level_is_honoured(
    cx: &mut TestAppContext,
) {
    let (core, fake) = cockpit("effort-typed", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    fake.streams.borrow()[0]
        .send(SessionEvent::Commands {
            commands: vec![ferrite_core::SessionCommand {
                name: "effort".into(),
                description: "Set effort level for model usage".into(),
                path: None,
                source: None,
            }],
        })
        .unwrap();
    tick(cx);
    cx.simulate_input("/eff");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let menu = view.popover(cx).expect("the / menu");
        let names: Vec<&str> = menu.rows.iter().map(|row| row.name.as_ref()).collect();
        assert_eq!(names, ["effort"], "one row, Ferrite's");
        assert!(matches!(
            menu.rows[0].consequence,
            Consequence::OpenEffortPicker
        ));
    });
    cx.simulate_input("ort high");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cockpit.read(cx).thread(thread).unwrap().effort(), Some("high"));
    });
    assert!(
        fake.sent.borrow().is_empty(),
        "a known level is not a prompt"
    );

    cx.simulate_input("/effort turbo");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        fake.sent.borrow().last().map(String::as_str),
        Some("/effort turbo"),
        "an unknown level goes to the provider as text"
    );
}

/// A new thread's foot says its permission mode where a live Thread's
/// picker stands, at the foot's left, the model at its right; clicking it
/// opens the Permissions menu for the draft's provider and the first send
/// starts the Session with the chosen mode.
#[gpui::test]
fn a_draft_says_its_permission_mode(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("draft-mode", 0);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    let dir = scratch("draft-mode-repo");
    std::fs::create_dir_all(&dir).unwrap();
    view.update(cx, |view, cx| {
        view.aim_launch(&dir, cx);
        let index = view.focused(cx);
        let _ = view.panes[index].update_draft(cx, |draft| {
            draft.binding.choose_provider(
                ProviderChoice {
                    provider: Provider::Gemini,
                    model: Some("gemini-4-neon".into()),
                },
                &[],
            );
        });
    });
    tick(cx);

    let index = view.read_with(cx, |view, cx| view.focused(cx));
    let mode = cx
        .debug_bounds(Box::leak(format!("draft-mode-{index}").into_boxed_str()))
        .expect("the draft's permission chip");
    let model = cx.debug_bounds("draft-model-picker").expect("the model chip");
    assert!(mode.right() < model.left(), "it leads the model: {mode:?} {model:?}");

    cx.simulate_click(mode.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("mode-menu").is_some(), "mode menu opens on a draft");

    // Auto is sorted first (`mode-segment-0`).
    let auto = cx.debug_bounds("mode-segment-0").expect("Auto row");
    cx.simulate_click(auto.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("mode-menu").is_none(), "picking shuts the menu");
    view.read_with(cx, |view, cx| {
        let draft = view.panes[index].read(cx).draft().expect("still a draft");
        assert_eq!(draft.binding.permission_mode(), Some("auto"));
    });

    cx.simulate_input("hello neon");
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(fake.spawned.borrow().last().map(|c| c.provider), Some(Provider::Gemini));
    assert_eq!(
        fake.spawned_modes.borrow().last().and_then(|m| m.as_deref()),
        Some("auto"),
        "the chosen draft permission mode reaches SpawnRequest"
    );
}


/// A draft's model chip is the live Thread's: one chip, the effort in
/// force beside the model, opening the model picker on the draft's band.
/// A rung picked in its Reasoning column names the chip, and the first
/// send starts the Thread on that effort.
#[gpui::test]
fn the_draft_model_chip_sets_its_effort_in_the_reasoning_column(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("draft-effort", 0);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    tick(cx);
    assert!(
        cx.debug_bounds("draft-effort-picker").is_none(),
        "no effort chip of its own"
    );
    let steps = view.read_with(cx, |view, cx| {
        let (steps, _, chosen) = view
            .draft_effort_ladder(view.focused(cx), cx)
            .expect("the premise: the default model takes an effort");
        assert!(chosen.is_some(), "the chip names the level in force");
        steps
    });
    let chip = cx.debug_bounds("draft-model-picker").expect("the model chip");
    cx.simulate_click(chip.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, _| {
        let open = view.model_picker().expect("the model picker is open");
        assert!(matches!(open.pane(), Some(PaneIdentity::Draft(_))));
    });
    let high = steps
        .iter()
        .position(|step| step == "high")
        .expect("the ladder offers high");
    let pick = cx
        .debug_bounds(Box::leak(format!("model-picker-effort-{high}").into_boxed_str()))
        .expect("every level is a rung");
    cx.simulate_click(pick.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.model_picker().is_some(), "the docked picker stays open");
        let draft = view.panes[view.focused(cx)].read(cx).draft().expect("still a draft");
        assert_eq!(draft.binding.effort(), Some("high"));
    });
    cx.simulate_keystrokes("escape");
    tick(cx);
    cx.simulate_input("go");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let thread = view.panes[0].thread().expect("bootstrapped");
        assert_eq!(view.cockpit.read(cx).thread(thread).unwrap().effort(), Some("high"));
    });
}

/// #25: the mouse door — a click on the model chip opens the picker.
/// The sweep covers the Composer's toolbar from its right (where the
/// model chip rides, left of send) so the test does not
/// encode the chip's exact position.
#[gpui::test]
fn clicking_the_footer_chip_opens_the_provider_picker(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("provider-chip-click", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);

    let toolbar = cx.debug_bounds("composer-toolbar").unwrap();
    let row = toolbar.center().y;
    let right = f32::from(toolbar.right());
    let mut opened = false;
    'sweep: for y in [row - px(4.), row, row + px(4.)] {
        for x in (0..60).map(|step| right - 40. - step as f32 * 8.) {
            cx.simulate_mouse_down(
                gpui::point(px(x), y),
                gpui::MouseButton::Left,
                gpui::Modifiers::none(),
            );
            cx.run_until_parked();
            if view.read_with(cx, |view, _| view.model_picker().is_some()) {
                opened = true;
                break 'sweep;
            }
        }
    }
    assert!(opened, "the sweep never found the chip");
    view.read_with(cx, |view, _| {
        assert!(view.model_picker().is_some(), "open");
    });
}

//! The chips under the Composer and the menus they hang.
#[allow(unused_imports)]
use super::*;
use ferrite_core::account::{Account, AccountId, AccountLabel, AccountSet, Held, Record, Token};
use ferrite_core::protocol::{WireRateLimits, WireRateWindow};
use ferrite_settings::accounts::{AccountsInputs, MachineFacts, SignIn};

/// The panel's Context section reads the Session's reported context
/// window, following live readings and never inventing a window. Account
/// windows are not the panel's: the Composer's ring reads them, and a
/// click opens the prototype's `Plan usage limits` float over it — its
/// foot `S3` above the ring's box, their left edges level. One account
/// to run on is no choice, so the card has no Account section; with three
/// (ADR 0055) it has, its tick on `Follow active` and its meters on the
/// active account's readings. A press on an account pins the Thread to it
/// and the meters read that account; ↑ and ⏎ pick as a press does, and
/// `Follow active` clears the pin. A new chat's card offers the same
/// choice: a press pins the draft, and its first send starts the Thread
/// pinned, its first Session on the account.
#[gpui::test]
fn the_context_section_reads_the_window_and_the_ring_the_plan(cx: &mut TestAppContext) {
    use ferrite_ui::theme::{S2, S3};
    let (core, fake) = cockpit("context-tab", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    let usage = |total_tokens: u64, context_window: Option<u64>| SessionEvent::TokenUsage {
        total_tokens,
        input_tokens: total_tokens,
        cached_input_tokens: 0,
        output_tokens: 0,
        reasoning_output_tokens: 0,
        context_window,
    };
    // A window never named is not invented.
    fake.streams.borrow()[0].send(usage(9_000, None)).unwrap();
    tick(cx);
    assert!(
        cx.debug_bounds("context-usage-maximum-unknown").is_some(),
        "unknown limit is not invented"
    );
    fake.streams.borrow()[0]
        .send(usage(64_000, Some(200_000)))
        .unwrap();
    tick(cx);
    assert!(cx.debug_bounds("context-usage-current-64000").is_some());
    assert!(cx.debug_bounds("context-usage-context-32").is_some());
    assert!(
        cx.debug_bounds("plan-usage-ring").is_none(),
        "no account window reported: no ring"
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    fake.streams.borrow()[0]
        .send(SessionEvent::RateLimits {
            five_hour: Some(ferrite_core::RateLimitWindow {
                used_fraction: 0.52,
                resets_at: Some(now + 3_600),
            }),
            weekly: Some(ferrite_core::RateLimitWindow {
                used_fraction: 0.08,
                resets_at: Some(now + 2 * 86_400),
            }),
        })
        .unwrap();
    fake.streams.borrow()[0]
        .send(usage(124_000, Some(200_000)))
        .unwrap();
    tick(cx);
    assert!(cx.debug_bounds("context-usage-current-124000").is_some());
    assert!(cx.debug_bounds("context-usage-maximum-200000").is_some());
    let ring = cx
        .debug_bounds("plan-usage-ring")
        .expect("the ring reads the plan");
    assert!(
        cx.debug_bounds("plan-usage-card").is_none(),
        "shut until pressed"
    );
    cx.simulate_click(ring.center(), gpui::Modifiers::none());
    tick(cx);
    let card = cx
        .debug_bounds("plan-usage-card")
        .expect("a press opens it");
    assert!(cx.debug_bounds("plan-usage-52").is_some());
    assert!(cx.debug_bounds("plan-usage-8").is_some());
    assert_eq!(card.bottom(), ring.top() - px(S3));
    assert_eq!(card.left(), ring.left());
    assert_eq!(card.size.width, px(ferrite_ui::theme::USAGE_POP_W + 2. * S2));
    fake.streams.borrow()[0].send(usage(31_000, None)).unwrap();
    tick(cx);
    assert!(
        cx.debug_bounds("context-usage-current-31000").is_some(),
        "the section follows live usage"
    );
    assert!(
        cx.debug_bounds("context-usage-maximum-200000").is_some(),
        "a report without a window keeps the one last named (e3543a31)"
    );
    assert!(
        cx.debug_bounds("plan-usage-accounts").is_none(),
        "one account to run on: no Account section"
    );
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    view.update(cx, |view, cx| {
        view.close_popup(cx);
        view.accounts_shown = Some(three_accounts(thread.machine()));
    });
    tick(cx);
    cx.simulate_click(ring.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("plan-usage-accounts").is_some(), "three accounts: a choice");
    for at in 0..4 {
        assert!(debug_bounds(cx, format!("account-row-{at}")).is_some(), "row {at}");
    }
    assert_eq!(ticked(cx), Some(0), "no pin: the tick on Follow active");
    assert!(cx.debug_bounds("plan-usage-71").is_some(), "the active account's week");
    assert!(cx.debug_bounds("plan-usage-22").is_some(), "the active account's 5 hours");
    let studio_row = cx.debug_bounds("account-row-2").expect("studio's row");
    cx.simulate_click(studio_row.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(pin(&view, thread, cx), Some(studio()), "a press pins the Thread");
    assert!(cx.debug_bounds("plan-usage-card").is_some(), "the card stays up");
    assert_eq!(ticked(cx), Some(2), "the tick on the account pinned");
    assert!(cx.debug_bounds("plan-usage-93").is_some(), "the pinned account's week");
    assert!(cx.debug_bounds("plan-usage-8").is_some(), "the pinned account's 5 hours");
    cx.simulate_keystrokes("up enter");
    tick(cx);
    assert_eq!(pin(&view, thread, cx), Some(work()), "↑ then ⏎ pins the row above");
    cx.simulate_keystrokes("up enter");
    tick(cx);
    assert_eq!(pin(&view, thread, cx), None, "Follow active clears the pin");
    assert_eq!(ticked(cx), Some(0));

    view.update(cx, |view, cx| {
        view.close_popup(cx);
        view.open_draft(DraftTarget::Main, cx);
        let draft = view.panes[view.focused(cx)].identity;
        view.toggle_usage_card(draft, cx);
    });
    tick(cx);
    assert!(cx.debug_bounds("plan-usage-accounts").is_some(), "a draft has the choice too");
    assert_eq!(ticked(cx), Some(0), "a new chat follows the active account");
    let studio_row = cx.debug_bounds("account-row-2").expect("studio's row");
    cx.simulate_click(studio_row.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(ticked(cx), Some(2));
    assert!(cx.debug_bounds("plan-usage-93").is_some(), "the pinned account's week");
    let started = fake.spawned_accounts.borrow().len();
    view.update(cx, |view, cx| {
        let draft = view.panes[view.focused(cx)].read(cx).draft().and_then(|draft| draft.binding.pin().cloned());
        assert_eq!(draft, Some(studio()), "a press pins the draft");
        view.close_popup(cx);
        view.panes[view.focused(cx)]
            .composer(cx)
            .update(cx, |composer, cx| composer.set("on the studio account".into(), cx));
        view.bootstrap_draft(view.focused(cx), cx);
    });
    tick(cx);
    assert_eq!(fake.spawned_accounts.borrow()[started..], [studio()], "the first Session, on the pin");
    let started = view.read_with(cx, |view, cx| view.panes[view.focused(cx)].thread().expect("a Thread now"));
    assert_eq!(pin(&view, started, cx), Some(studio()), "the Thread is pinned from its start");
}

/// A Thread on a served model wears the server glyph on its model chip,
/// and draws on no subscription: whatever accounts Claude holds and
/// whatever window a Session reports, it has no ring and nothing to pin.
#[gpui::test]
fn a_thread_on_a_served_model_wears_the_server_glyph_and_draws_on_no_plan(cx: &mut TestAppContext) {
    use crate::cockpit::model_picker::Tab;
    use ferrite_ui::provider::Origin;
    let (core, fake) = cockpit("served-chip", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let gpu = ferrite_core::endpoint::EndpointName::parse("gpu").unwrap();
    let mut models = vec![ferrite_core::ModelInfo::bare("sonnet")];
    models.extend(ferrite_core::endpoint::rows(&gpu, &["qwen3-coder-30b".into()]));
    fake.streams.borrow()[0].send(SessionEvent::Models { models }).unwrap();
    tick(cx);
    let mark_holds_the_glyph = |cx: &mut gpui::VisualTestContext| {
        let mark = cx.debug_bounds("model-chip-mark").expect("the chip's mark");
        cx.debug_bounds("self-hosted-mark").is_some_and(|glyph| mark.contains(&glyph.center()))
    };
    assert!(!mark_holds_the_glyph(cx), "a subscription's model wears Claude's mark");

    view.update(cx, |view, cx| {
        view.open_provider_picker(thread, cx);
        let picker = view.model_picker().unwrap().view.clone();
        picker.update(cx, |picker, cx| picker.show_tab(Tab::Origin(Origin::SelfHosted), cx));
    });
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);
    view.update(cx, |view, cx| {
        view.close_popup(cx);
        view.accounts_shown = Some(three_accounts(thread.machine()));
    });
    fake.streams.borrow().last().unwrap()
        .send(SessionEvent::RateLimits {
            five_hour: Some(ferrite_core::RateLimitWindow { used_fraction: 0.52, resets_at: None }),
            weekly: None,
        })
        .unwrap();
    tick(cx);
    assert!(mark_holds_the_glyph(cx), "a served model wears the server glyph");
    assert!(cx.debug_bounds("plan-usage-ring").is_none(), "no subscription: no ring");
    view.read_with(cx, |view, cx| {
        let usage = view.plan_usage(PaneIdentity::Thread(thread), cx).expect("its reading");
        assert!(usage.accounts.is_none(), "nothing to pin");
        assert_eq!(usage.limits, Default::default(), "no window");
        assert_eq!(usage.plan.as_deref(), Some("Self-hosted"));
    });
}

/// Two held Claude accounts, `work` active at 71% of its week and `studio`
/// at 93%, and the CLI signed in as `personal`, unread, on `machine`.
fn three_accounts(machine: MachineId) -> AccountsInputs {
    let mut set = AccountSet::default();
    for (id, made_ms) in [("a1-work", 1), ("b2-studio", 2)] {
        set.apply(Record {
            id: AccountId::new(id),
            changed_ms: made_ms,
            held: Some(Held::Token(Token {
                provider: Provider::Claude,
                label: AccountLabel::default(),
                made_ms,
            })),
        });
    }
    set.activate(Provider::Claude, work(), 3);
    let label = |name: &str, plan: &str| AccountLabel {
        name: Some(name.into()),
        plan: Some(plan.into()),
    };
    let read = |five_hour: f32, weekly: f32| {
        let window = |used_fraction| {
            Some(WireRateWindow {
                used_fraction,
                resets_at: None,
                saved_at: Some(1),
            })
        };
        WireRateLimits {
            five_hour: window(five_hour),
            weekly: window(weekly),
        }
    };
    let unread = WireRateLimits {
        five_hour: None,
        weekly: None,
    };
    AccountsInputs {
        set,
        machines: vec![MachineFacts {
            key: machine,
            name: "This computer".into(),
            here: true,
            reachable: true,
            held: Vec::new(),
            accounts: vec![
                (Provider::Claude, work(), label("alex@work.example", "Max 20x"), read(0.22, 0.71)),
                (Provider::Claude, studio(), label("studio@work.example", "Max 5x"), read(0.08, 0.93)),
                (Provider::Claude, Account::Cli, label("personal@home.example", "Pro"), unread),
                (Provider::Codex, Account::Cli, AccountLabel::default(), read(0.35, 0.62)),
            ],
            reading: Vec::new(),
            sign_ins: Provider::ALL.map(|provider| (provider, SignIn::SignedIn)).to_vec(),
            failure: None,
        }],
        endpoints: Vec::new(),
    }
}

fn work() -> Account {
    Account::Held(AccountId::new("a1-work"))
}

fn studio() -> Account {
    Account::Held(AccountId::new("b2-studio"))
}

/// The Account section's row whose bounds hold the tick.
fn ticked(cx: &mut gpui::VisualTestContext) -> Option<usize> {
    let tick = cx.debug_bounds("float-check")?;
    (0..8).find(|at| {
        debug_bounds(cx, format!("account-row-{at}"))
            .is_some_and(|row| row.contains(&tick.center()))
    })
}

fn pin(view: &Entity<CockpitView>, thread: ThreadKey, cx: &mut gpui::VisualTestContext) -> Option<Account> {
    view.read_with(cx, |view, cx| view.cockpit.read(cx).thread(thread)?.pin().cloned())
}

/// The model picker hangs from the Composer's foot as the prototype's
/// does: its right edge the send button and `S4` in from the box's, its
/// foot `S2` into the foot's top, over the model chip.
#[gpui::test]
fn the_model_picker_hangs_from_the_composer_foot(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("model-picker-place", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(800.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    view.update(cx, |view, cx| view.open_provider_picker(thread, cx));
    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let menu = cx.debug_bounds("model-picker").expect("the picker is open");
    let chip = debug_bounds(cx, format!("model-picker-{}", thread.thread().get()))
        .expect("the model chip rides the toolbar");
    let composer = cx.debug_bounds("composer-block").unwrap();
    use ferrite_ui::theme::{BAR_LG, CTL, S2, S4};
    assert!(
        (menu.bottom() - (composer.bottom() - px(BAR_LG - S2))).abs() <= px(1.5),
        "its foot into the box's foot: {menu:?} / {composer:?}"
    );
    assert!(
        (menu.right() - (composer.right() - px(S4 + CTL + S4))).abs() <= px(1.5),
        "the send button and S4 in from the box's right: {menu:?} / {composer:?}"
    );
    assert!(menu.bottom() <= chip.top(), "over its chip: {menu:?} / {chip:?}");
}

/// A tray image that cannot be read says so in its chip, in `DANGER`; one
/// that can shows its picture.
#[gpui::test]
fn an_unreadable_tray_image_says_failed(cx: &mut TestAppContext) {
    const PNG: [u8; 70] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82];
    let (core, _fake) = cockpit("tray-failed", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    let good = std::env::temp_dir().join(format!("ferrite-tray-failed-{}.png", std::process::id()));
    std::fs::write(&good, PNG).unwrap();
    let files = [good.clone(), std::path::PathBuf::from("/nonexistent/gone.png")];
    view.update(cx, |view, cx| {
        view.panes[0]
            .composer(cx)
            .update(cx, |composer, cx| composer.add_files(&files, cx));
    });
    tick(cx);
    assert!(cx.debug_bounds("tray-image-0").is_some() && cx.debug_bounds("tray-image-1").is_some());
    let failed = cx.debug_bounds("attachment-failed").expect("the missing file fails");
    let gone = cx.debug_bounds("tray-image-1").unwrap();
    let picture = cx.debug_bounds("tray-image-0").unwrap();
    assert!(gone.contains(&failed.center()) && !picture.contains(&failed.center()));
}

/// A draft's Project menu hangs off its chip in the card's head: its left
/// edge at the chip's, dropping under it.
#[gpui::test]
fn a_draft_band_menu_hangs_off_its_chip_in_the_head(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("band-menu-place", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    view.update(cx, |view, cx| view.open_draft(DraftTarget::Main, cx));
    tick(cx);
    let chip = cx.debug_bounds("band-chip-0").expect("the Project chip");
    cx.simulate_mouse_down(chip.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(chip.center(), MouseButton::Left, gpui::Modifiers::none());
    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    view.read_with(cx, |view, _| {
        assert!(view
            .band_menu()
            .is_some_and(|open| open.kind.chip == pane::BandChip::Project));
    });
    let menu = cx.debug_bounds("composer-menu").expect("the menu is drawn");
    assert!(
        (menu.left() - chip.left()).abs() <= px(1.5),
        "the menu stands on its chip: {menu:?} / {chip:?}"
    );
    assert!(
        menu.top() >= chip.bottom() + px(ferrite_ui::theme::S3),
        "it drops under its chip: {menu:?} / {chip:?}"
    );
}

/// The `+` menu's `Plugins ›` lists the plugins a Session's commands come
/// from, as the provider says, each with its own commands.
#[test]
fn plugins_are_read_off_their_commands_sources() {
    let command = |name: &str, plugin: Option<&str>| ferrite_core::SessionCommand {
        name: name.into(),
        description: String::new(),
        path: None,
        source: Some(match plugin {
            Some(plugin) => ferrite_core::CommandSource::Plugin {
                plugin: plugin.into(),
            },
            None => ferrite_core::CommandSource::Skill,
        }),
    };
    let commands = [
        command("review", None),
        command("superpowers:brainstorm", Some("superpowers")),
        command("odd:name", None),
        command("superpowers:plan", Some("superpowers")),
        command("figma:inspect", Some("figma")),
    ];
    let plugins = plugins(&commands);
    let listed: Vec<(&str, Vec<&str>)> = plugins
        .iter()
        .map(|(plugin, commands)| {
            (
                plugin.as_str(),
                commands
                    .iter()
                    .map(|command| command.name.as_str())
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (
                "superpowers",
                vec!["superpowers:brainstorm", "superpowers:plan"]
            ),
            ("figma", vec!["figma:inspect"]),
        ]
    );
}

/// The `+` menu hangs from the `+`'s left edge, its foot `S3` over the
/// `+`'s top (the prototype's Composer pops), and its `Connectors ›`
/// lists the Session's MCP servers: a pick signs in to one waiting on it;
/// `Manage connectors` opens the panel.
#[gpui::test]
fn the_plus_menu_reaches_the_connectors(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("plus-connectors", 1);
    bind_production_keys(cx);
    *fake.native_controls.borrow_mut() = true;
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::McpServers {
            servers: vec![ferrite_core::McpServer {
                name: "search".into(),
                status: ferrite_core::McpStatus::NeedsAuth,
                error: None,
            }],
        })
        .unwrap();
    tick(cx);
    let open = |view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |view, cx| {
            let pane = view.panes[0].identity;
            view.show_popup(Popup::Attach { pane, focus: cx.focus_handle() }, cx);
            cx.notify();
        });
        tick(cx);
        let row = cx
            .debug_bounds("choice-submenu-row-0")
            .expect("Connectors rides the + menu");
        cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
        tick(cx);
    };
    open(&view, cx);
    let plus = cx.debug_bounds("composer-attach").expect("the +");
    let menu = cx.debug_bounds("choice-menu").expect("the + menu");
    assert_eq!(
        (menu.left(), menu.bottom()),
        (plus.left(), plus.top() - px(ferrite_ui::theme::S3)),
        "the menu hangs from the +, over the box, not the sidebar: {menu:?} / {plus:?}"
    );
    let server = cx.debug_bounds("choice-sub-0").expect("the server's row");
    cx.simulate_click(server.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(fake
        .controls
        .borrow()
        .contains(&ferrite_core::SessionControl::LoginMcp {
            server: "search".into()
        }));
    // The Thread's Panel shut, as the operator shuts it (ADR 0039: the
    // Panel opens and shuts per Thread).
    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    tick(cx);
    assert!(cx.debug_bounds("panel").is_none(), "the premise: the panel is shut");
    open(&view, cx);
    let manage = cx.debug_bounds("choice-sub-1").expect("Manage connectors");
    cx.simulate_click(manage.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("panel").is_some(), "the panel shows");
    view.read_with(cx, |view, _| {
        assert!(view.popup().is_none(), "a pick closes the menu");
        let thread = view.panes[0].thread().expect("a Thread");
        assert_eq!(
            view.active_surface(thread),
            Some(crate::cockpit::surfaces::SurfaceId::Overview),
            "on its Overview, where the connectors are"
        );
    });
}

/// `Plugins ›` opens a list of the Session's plugins, each its own
/// submenu of its commands (Claude's); a pick starts the command on the
/// line as a chip, sent as the plain `/plugin:command` it reads.
#[gpui::test]
fn the_plus_menu_opens_each_plugins_commands(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("plus-plugins", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    let command = |name: &str| ferrite_core::SessionCommand {
        name: name.into(),
        description: "A plugin's command".into(),
        path: None,
        source: Some(ferrite_core::CommandSource::Plugin {
            plugin: "tdd".into(),
        }),
    };
    fake.streams.borrow()[0]
        .send(SessionEvent::Commands {
            commands: vec![command("tdd:red"), command("tdd:green")],
        })
        .unwrap();
    tick(cx);
    view.update(cx, |view, cx| {
        let pane = view.panes[0].identity;
            view.show_popup(Popup::Attach { pane, focus: cx.focus_handle() }, cx);
        cx.notify();
    });
    tick(cx);
    let plugins = cx
        .debug_bounds("choice-submenu-row-0")
        .expect("Plugins rides the + menu");
    cx.simulate_mouse_move(plugins.center(), None, gpui::Modifiers::none());
    tick(cx);
    let plugin = cx
        .debug_bounds("choice-sub-submenu-0")
        .expect("the plugin's own row, a submenu");
    cx.simulate_mouse_move(plugin.center(), None, gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("choice-deep-1").is_some(), "both commands");
    let green = cx.debug_bounds("choice-deep-1").unwrap();
    cx.simulate_click(green.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(composer_text(&view, cx), "/tdd:green ");
    view.read_with(cx, |view, cx| {
        assert!(view.popup().is_none(), "a pick closes the menu");
        assert_eq!(
            view.panes[0].read(cx).composer.read(cx).chips(),
            [SharedString::from("/tdd:green")]
        );
    });
}

/// An image in the tray is a chip like any other file (the prototype's
/// `.chip.img`), led by its own picture, in the draft's order: a click
/// opens it in the lightbox among the tray's images, and its `×` removes
/// it alone.
#[gpui::test]
fn a_tray_image_is_a_chip_with_its_picture(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("tray-thumbnail", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    let files = [
        real_file("tray-thumbnail-a", "tray-a.png"),
        real_file("tray-thumbnail-notes", "notes.md"),
        real_file("tray-thumbnail-b", "tray-b.jpg"),
    ];
    view.update(cx, |view, cx| {
        view.panes[0]
            .composer(cx)
            .update(cx, |composer, cx| composer.add_files(&files, cx));
    });
    tick(cx);
    let chip = cx
        .debug_bounds("tray-image-0")
        .expect("the first image's chip");
    let note = cx.debug_bounds("tray-file-1").expect("the file's chip");
    let last = cx.debug_bounds("tray-image-2").expect("the second image's");
    assert_eq!(chip.size.height, px(ferrite_ui::theme::CTL_SM));
    assert!(
        chip.top() == note.top() && note.top() == last.top(),
        "one row: {chip:?} {note:?} {last:?}"
    );
    assert!(chip.right() < note.left() && note.right() < last.left(), "in order");

    cx.simulate_click(chip.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(
        cx.debug_bounds("image-viewer").is_some(),
        "a click opens the lightbox"
    );
    cx.simulate_keystrokes("escape");
    tick(cx);

    let remove = cx
        .debug_bounds("tray-image-0-remove")
        .expect("the chip's ×");
    assert!(chip.contains(&remove.center()), "in the chip: {remove:?} / {chip:?}");
    cx.simulate_click(remove.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, cx| {
        let prompt = view.panes[0].read(cx).composer.read(cx).prompt();
        assert_eq!(
            ferrite_core::prompt_files::paths(&prompt, None),
            [files[1].clone(), files[2].clone()],
            "the × removes that image alone"
        );
    });
}

/// The skill tokens the first Pane's line last drew in `MERGED`.
fn skill_ranges(
    view: &gpui::Entity<CockpitView>,
    cx: &mut gpui::VisualTestContext,
) -> Vec<std::ops::Range<usize>> {
    view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).skill_ranges())
}

/// A typed skill on a Codex Thread is a skill token, and the caret steps
/// over it: an edit can never break it into prose that half-matches.
#[gpui::test]
fn a_typed_skill_on_a_codex_thread_is_one_token(cx: &mut TestAppContext) {
    let (core, fake, _checkout) = bound_cockpit("typed-skill-chip", Provider::Codex);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::Commands {
            commands: vec![ferrite_core::SessionCommand {
                name: "to-spec".into(),
                description: "Turn the conversation into a spec".into(),
                path: None,
                source: Some(ferrite_core::CommandSource::Skill),
            }],
        })
        .unwrap();
    tick(cx);

    cx.simulate_input("/to-spec now");
    tick(cx);
    assert_eq!(skill_ranges(&view, cx), [0..8], "`/to-spec` is a skill");

    cx.simulate_keystrokes("home right");
    cx.simulate_input("s");
    tick(cx);
    assert_eq!(
        composer_text(&view, cx),
        "/to-specs now",
        "→ steps over the token whole, so the letter lands after it"
    );
    assert!(
        skill_ranges(&view, cx).is_empty(),
        "`/to-specs` is no skill"
    );
    cx.simulate_keystrokes("backspace end backspace backspace backspace");
    tick(cx);
    assert_eq!(composer_text(&view, cx), "/to-spec ");
    cx.simulate_keystrokes("backspace backspace");
    tick(cx);
    assert_eq!(composer_text(&view, cx), "", "⌫ after the token takes it whole");
}

/// T3's grammar: `$` opens the skills, and the pick lands as a `$name`
/// skill token, which goes on the wire as the `/name` the providers read.
/// `/` still opens the commands.
#[gpui::test]
fn dollar_opens_the_skills_and_the_pick_is_a_skill_token(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("dollar-skills", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    let mut commands = menu_commands();
    commands.push(ferrite_core::SessionCommand {
        name: "grill-me".into(),
        description: "A relentless interview".into(),
        path: None,
        source: Some(ferrite_core::CommandSource::Skill),
    });
    fake.streams.borrow()[0]
        .send(SessionEvent::Commands { commands })
        .unwrap();
    tick(cx);

    cx.simulate_input("plan it $gri");
    tick(cx);
    let rows = menu_names(&view, cx);
    assert_eq!(rows, ["grill-me"], "only skills under `$`");
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(composer_text(&view, cx), "plan it $grill-me ");
    assert_eq!(skill_ranges(&view, cx), [8..17], "the pick is a skill token");
    cx.simulate_input("now");
    cx.simulate_keystrokes("escape enter");
    tick(cx);
    assert_eq!(fake.sent.borrow().as_slice(), ["plan it /grill-me now"]);

    cx.simulate_input("$5 and $zzz");
    tick(cx);
    assert_eq!(
        menu_names(&view, cx),
        ["No skills found. Try / to browse provider commands."]
    );
    view.update(cx, |view, cx| {
        view.panes[0]
            .composer(cx)
            .update(cx, |composer, cx| composer.set(String::new(), cx));
    });
    cx.simulate_input("/com");
    tick(cx);
    assert!(
        menu_names(&view, cx).contains(&"commit".to_string()),
        "`/` still opens the commands"
    );
}

/// The open Composer menu's row names, top first.
fn menu_names(view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, cx| {
        view.popover(cx)
            .map(|open| open.rows.iter().map(|row| row.row.name.to_string()).collect())
            .unwrap_or_default()
    })
}

/// The owner's second case: a skill picked after prose (↵) is a skill
/// token at the end of the sentence.
#[gpui::test]
fn a_skill_picked_after_prose_is_a_token(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("picked-skill-chip", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::Commands {
            commands: vec![ferrite_core::SessionCommand {
                name: "mattpocock-skills:grill-with-docs".into(),
                description: "Grill the plan against the docs".into(),
                path: None,
                source: Some(ferrite_core::CommandSource::Plugin {
                    plugin: "mattpocock-skills".into(),
                }),
            }],
        })
        .unwrap();
    tick(cx);

    cx.simulate_input("details for their venue /grill");
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(
        composer_text(&view, cx),
        "details for their venue /mattpocock-skills:grill-with-docs "
    );
    let ranges = skill_ranges(&view, cx);
    assert_eq!(ranges.len(), 1, "the pick is a skill: {ranges:?}");
    assert_eq!(ranges[0].start, "details for their venue ".len());
}

/// A draft restored, or pasted, keeps its chips: the line knows the
/// Session's commands, not just what was picked into it; and the chip is
/// display only — the send is the plain `/name`.
#[gpui::test]
fn a_restored_draft_keeps_its_skill_chip_and_sends_plain_text(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("restored-skill-chip", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::Commands {
            commands: menu_commands(),
        })
        .unwrap();
    tick(cx);

    view.update(cx, |view, cx| {
        view.panes[0].composer(cx).update(cx, |composer, cx| {
            composer.set("please /code-review then /commit".into(), cx)
        });
    });
    tick(cx);
    let commands = view.read_with(cx, |view, cx| {
        view.panes[0]
            .read(cx).composer
            .read(cx)
            .drawn_tokens(ferrite_pane::composer::TokenKind::Command)
    });
    assert_eq!(commands.len(), 2, "both commands are tokens");

    cx.simulate_keystrokes("escape enter");
    tick(cx);
    assert_eq!(
        fake.sent.borrow().as_slice(),
        ["please /code-review then /commit"]
    );
}

/// A skill in a sent prompt's bubble is blue text like the Composer's
/// (`MERGED`, no chip); under the pointer it takes a faint wash and a
/// card above it reads the full name, then the catalogue's description as
/// the `/` picker has it. A `/word` the Session does not list stays plain.
#[gpui::test]
fn a_skill_in_a_sent_bubble_is_blue_with_its_description_on_hover(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("skill-bubble", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::Commands {
            commands: vec![ferrite_core::SessionCommand {
                name: "mattpocock-skills:grill-me".into(),
                description:
                    "(mattpocock-skills) A relentless interview to sharpen a plan or design."
                        .into(),
                path: None,
                source: Some(ferrite_core::CommandSource::Plugin {
                    plugin: "mattpocock-skills".into(),
                }),
            }],
        })
        .unwrap();
    tick(cx);
    view.update(cx, |view, cx| {
        view.panes[0].composer(cx).update(cx, |composer, cx| {
            composer.set(
                "/mattpocock-skills:grill-me this is a test /nonesuch".into(),
                cx,
            )
        });
    });
    tick(cx);
    cx.simulate_keystrokes("escape enter");
    tick(cx);
    let skill = cx
        .debug_bounds("prompt-skill-mattpocock-skills:grill-me")
        .expect("the skill draws as its own inline token");
    let bubble = cx.debug_bounds("transcript-prompt").expect("the bubble");
    assert!(
        bubble.contains(&skill.center()) && skill.right() < bubble.right() - px(100.),
        "inside the bubble, just the token: {skill:?} in {bubble:?}"
    );
    assert!(
        cx.debug_bounds("prompt-skill-nonesuch").is_none(),
        "an unknown /word is plain text"
    );

    cx.simulate_mouse_move(skill.center(), None, gpui::Modifiers::none());
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    tick(cx);
    let name = cx.debug_bounds("skill-tip-name").expect("the card's name");
    let description = cx
        .debug_bounds("skill-tip-description")
        .expect("and its description");
    assert!(
        name.bottom() <= description.top() + px(1.),
        "name, then description"
    );
    assert!(
        description.bottom() <= skill.top() || description.top() >= skill.bottom(),
        "the card stands clear of the token"
    );
    assert!(
        name.size.width <= px(ferrite_ui::theme::SKILL_TIP_W)
            && description.size.height > px(ferrite_ui::theme::LH_SM),
        "wrapped at its width: {name:?} {description:?}"
    );
}

/// A file added to the draft grows into the tray (`CHIP_IN`); the files
/// a draft is put back with stand where they are.
#[gpui::test]
fn an_added_attachment_grows_in_and_a_restored_one_stands(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("tray-chip-in", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let added = std::path::PathBuf::from("/tmp/notes.md");
    let composer = view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.clone());
    composer.update(cx, |composer, cx| {
        composer.add_files(std::slice::from_ref(&added), cx)
    });
    let growing = |cx: &mut gpui::VisualTestContext| {
        composer.read_with(cx, |composer, cx| composer.files_growing(cx))
    };
    assert!(growing(cx).contains(&added), "it grows in");
    let text = composer.read_with(cx, |composer, _| composer.editable());
    composer.update(cx, |composer, cx| composer.take(cx));
    composer.update(cx, |composer, cx| composer.set(text, cx));
    assert!(growing(cx).is_empty(), "a draft put back stands");
    composer.update(cx, |composer, cx| composer.take(cx));
    composer.update(cx, |composer, cx| {
        composer.add_files(std::slice::from_ref(&added), cx)
    });
    cx.executor().advance_clock(Duration::from_millis(
        ferrite_ui::theme::MOTION_CHIP_IN.ms,
    ));
    assert!(growing(cx).is_empty(), "and stands once it has grown");
}

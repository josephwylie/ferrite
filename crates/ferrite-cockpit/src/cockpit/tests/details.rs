//! The Thread details card (`ferrite_pane::details`, opened and shut by
//! `cockpit/details.rs`): the Thread's lightweight
//! context, reachable beside the tool the Panel holds, with its own
//! visibility, focus and dismissal.
use super::*;
use crate::cockpit::surfaces::SurfaceId;

fn solo<'a>(
    name: &str,
    width: f32,
    cx: &'a mut TestAppContext,
) -> (
    Entity<CockpitView>,
    ThreadKey,
    &'a mut gpui::VisualTestContext,
) {
    let (view, thread, _fake, cx) = solo_with_fake(name, width, cx);
    (view, thread, cx)
}

/// `solo`, with the fake provider its Thread's Session talks to.
fn solo_with_fake<'a>(
    name: &str,
    width: f32,
    cx: &'a mut TestAppContext,
) -> (
    Entity<CockpitView>,
    ThreadKey,
    Fake,
    &'a mut gpui::VisualTestContext,
) {
    let (core, fake, _checkout) = bound_cockpit(name, Provider::Claude);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(width), px(900.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    (view, thread, fake, cx)
}

fn composer_focused(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> bool {
    cx.update(|window, cx| {
        view.read(cx).panes[0]
            .read(cx).composer
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    })
}

fn open(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> bool {
    view.read_with(cx, |view, cx| view.panes[0].read(cx).details.is_open())
}

#[gpui::test]
fn the_card_opens_beside_the_panels_files(cx: &mut TestAppContext) {
    let (view, thread, cx) = solo("details-beside-files", 1440., cx);
    view.update(cx, |view, cx| {
        view.upsert_surface(thread, SurfaceId::Files, cx)
    });
    tick(cx);
    assert!(
        cx.debug_bounds("details-card").is_none(),
        "closed until asked"
    );

    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    let card = cx.debug_bounds("details-card").expect("⌘⇧B opens the card");
    let files = cx
        .debug_bounds("files")
        .expect("the Panel still shows Files");
    assert!(
        card.right() <= files.left(),
        "the card floats over the transcript, not the tool"
    );
    assert!(!composer_focused(&view, cx), "the card has the keyboard");
    assert_eq!(
        panel_tabs(&view, thread, cx).1,
        Some(SurfaceId::Files),
        "opening it leaves the Panel's tool alone"
    );
}

#[gpui::test]
fn the_title_bar_toggle_opens_and_shuts_it(cx: &mut TestAppContext) {
    let (view, _, cx) = solo("details-toggle", 1440., cx);
    let toggle = cx
        .debug_bounds("details-toggle")
        .expect("the title bar's toggle");
    cx.simulate_click(toggle.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(open(&view, cx));
    assert!(
        cx.debug_bounds("panel-toggle").is_some(),
        "beside the Panel's own toggle"
    );
    assert!(cx.debug_bounds("details-card").is_some());

    cx.simulate_click(toggle.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(
        !open(&view, cx),
        "a second press on the toggle shuts it, not reopens it"
    );
    assert!(cx.debug_bounds("details-card").is_none());
}

#[gpui::test]
fn escape_shuts_the_card_and_returns_the_keyboard_to_the_composer(cx: &mut TestAppContext) {
    let (view, thread, cx) = solo("details-escape", 1440., cx);
    view.update(cx, |view, cx| {
        view.upsert_surface(thread, SurfaceId::Files, cx)
    });
    tick(cx);
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(!open(&view, cx));
    assert!(cx.debug_bounds("details-card").is_none());
    assert!(
        cx.debug_bounds("files").is_some(),
        "Escape leaves the tool open"
    );
    assert!(composer_focused(&view, cx));
}

#[gpui::test]
fn a_press_outside_shuts_the_card(cx: &mut TestAppContext) {
    let (view, thread, cx) = solo("details-click-out", 1440., cx);
    view.update(cx, |view, cx| {
        view.upsert_surface(thread, SurfaceId::Files, cx)
    });
    tick(cx);
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    let card = cx.debug_bounds("details-card").unwrap();
    cx.simulate_click(card.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(open(&view, cx), "a press inside it keeps it");

    let files = cx.debug_bounds("files").unwrap();
    cx.simulate_click(files.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(!open(&view, cx), "a press outside shuts it");
    assert!(cx.debug_bounds("files").is_some(), "the tool stays");
}

/// The card's menu, once dismissed, no longer holds the card open: the
/// next press outside it shuts it.
#[gpui::test]
fn a_press_outside_shuts_the_card_after_its_menu_is_dismissed(cx: &mut TestAppContext) {
    let (view, thread, cx) = solo("details-menu-escape-out", 1440., cx);
    view.update(cx, |view, cx| {
        view.upsert_surface(thread, SurfaceId::Files, cx)
    });
    tick(cx);
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    let card = cx.debug_bounds("details-card").unwrap();
    cx.simulate_mouse_down(card.center(), MouseButton::Right, gpui::Modifiers::none());
    cx.simulate_mouse_up(card.center(), MouseButton::Right, gpui::Modifiers::none());
    tick(cx);
    assert_eq!(
        view.read_with(cx, |view, _| view.context_menu().map(|menu| menu.target)),
        Some(MenuTarget::Details(thread)),
        "a right press on the card opens its menu"
    );
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(view.read_with(cx, |view, _| view.context_menu().is_none()));
    assert!(open(&view, cx), "escape shuts the menu, not the card");

    let board = cx.debug_bounds("board").unwrap();
    let transcript = gpui::point(board.left() + px(60.), board.center().y);
    assert!(!card.contains(&transcript));
    cx.simulate_click(transcript, gpui::Modifiers::none());
    tick(cx);
    assert!(!open(&view, cx), "a press in the transcript shuts it");
}

#[gpui::test]
fn a_narrow_pane_opens_details_as_a_popover(cx: &mut TestAppContext) {
    let (view, thread, cx) = solo("details-narrow", 760., cx);
    cx.simulate_keystrokes("cmd-alt-b");
    tick(cx);
    assert!(cx.debug_bounds("panel").is_none());
    let surface = panel_tabs(&view, thread, cx).1;
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    assert!(open(&view, cx));
    assert!(cx.debug_bounds("details-card").is_some());
    assert!(
        cx.debug_bounds("panel").is_none(),
        "popover leaves panel visibility alone"
    );
    assert_eq!(panel_tabs(&view, thread, cx).1, surface);
}

#[gpui::test]
fn a_narrow_pane_keeps_the_panels_files_and_floats_the_card(cx: &mut TestAppContext) {
    let (view, thread, cx) = solo("details-narrow-files", 1440., cx);
    view.update(cx, |view, cx| {
        view.upsert_surface(thread, SurfaceId::Files, cx)
    });
    tick(cx);
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    assert!(
        cx.debug_bounds("details-card").is_some(),
        "the card floats beside Files at the default window size"
    );
    assert_eq!(
        panel_tabs(&view, thread, cx).1,
        Some(SurfaceId::Files),
        "Files stays the Panel's tool"
    );
}

#[gpui::test]
fn the_page_keys_leave_the_transcript_alone_while_the_card_has_them(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("details-page-keys", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(700.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: (0..80)
                .map(|line| format!("history line {line:03}\n\n"))
                .collect(),
        })
        .unwrap();
    tick(cx);
    let offset = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.panes[0]
                .read(cx).transcript()
                .unwrap()
                .read(cx)
                .scroll()
                .offset()
                .y
        })
    };
    let rest = offset(cx);
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    for key in ["pageup", "pagedown", "home", "end"] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert_eq!(offset(cx), rest, "{key} did not scroll the transcript");
    }
    assert!(open(&view, cx), "and did not shut the card");
}

#[gpui::test]
fn focus_moving_to_another_thread_shuts_the_card_it_left(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("details-two-threads", 2);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(900.)));
    tick(cx);
    let cards = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.panes
                .iter()
                .map(|pane| pane.read(cx).details.is_open())
                .collect::<Vec<_>>()
        })
    };
    view.update(cx, |view, cx| {
        view.focus_pane(0, cx);
        cx.notify();
    });
    tick(cx);
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    assert_eq!(cards(cx), [true, false]);

    view.update(cx, |view, cx| {
        view.focus_pane(1, cx);
        cx.notify();
    });
    tick(cx);
    assert_eq!(cards(cx), [false, false], "the card it left shuts");

    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    assert_eq!(cards(cx), [false, true], "the new Thread has its own");
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert_eq!(cards(cx), [false, false], "and Escape shuts it");
}

#[gpui::test]
fn the_card_hangs_below_the_find_bar(cx: &mut TestAppContext) {
    let (_, _, cx) = solo("details-find", 1440., cx);
    cx.simulate_keystrokes("cmd-f");
    tick(cx);
    let find = cx.debug_bounds("find-bar").expect("the find bar");
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    let card = cx.debug_bounds("details-card").expect("the card");
    assert!(
        card.top() >= find.bottom(),
        "clear of the find bar: {card:?} vs {find:?}"
    );
}

#[gpui::test]
fn the_card_leaves_with_its_exit_and_snaps_when_motion_is_reduced(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (view, _, cx) = solo("details-exit", 1440., cx);
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!open(&view, cx));
    let leaving = cx.debug_bounds("details-card").is_some();
    for _ in 0..40 {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
    assert!(
        cx.debug_bounds("details-card").is_none(),
        "gone once its exit ran (was leaving: {leaving})"
    );
}

/// The card is the prototype's `.dcard`: `DETAILS_W` wide, its groups in
/// its order (Environment, Branch, Changes, then Context once the menu
/// shows it) over `Choose what to show`; Environment names this computer,
/// and Context reads the window as `27% used · 109.9k / 400k`.
#[gpui::test]
fn the_card_draws_its_groups_in_the_prototypes_order(cx: &mut TestAppContext) {
    use ferrite_core::checkout::{BranchDiff, DiffBase};
    use ferrite_core::settings::ContextCardItem;
    let (view, thread, fake, cx) = solo_with_fake("details-groups", 1440., cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::ContextUsage {
            total_tokens: 109_900,
            context_window: Some(400_000),
        })
        .unwrap();
    view.update(cx, |view, cx| {
        view.change_settings(
            |settings| settings.context_card_preferences.set(ContextCardItem::Context, true),
            cx,
        );
        cx.notify();
    });
    tick(cx);
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    // Once the card's own read of its checkout has landed.
    view.update(cx, |view, cx| {
        view.facts.set_branches(vec![(thread, Some("feat/one-token-set".into()))]);
        view.facts.set_work(vec![(
            thread,
            Some(BranchDiff {
                against: DiffBase::Uncommitted,
                added: 212,
                removed: 340,
            }),
        )]);
        cx.notify();
    });
    tick(cx);
    let card = cx.debug_bounds("details-card").expect("the card");
    assert_eq!(card.size.width, px(ferrite_ui::theme::DETAILS_W));
    let tops: Vec<_> = [
        "details-environment",
        "details-branch",
        "details-changes",
        "details-context",
        "details-choose",
    ]
    .into_iter()
    .map(|group| cx.debug_bounds(group).unwrap_or_else(|| panic!("{group}")).top())
    .collect();
    assert!(tops.windows(2).all(|pair| pair[0] < pair[1]), "{tops:?}");
    let words = |selector: &'static str, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, _| window.debug_text(selector)).unwrap_or_default()
    };
    let environment = words("details-environment", cx);
    assert!(environment.iter().any(|line| line == "This computer"), "{environment:?}");
    assert_eq!(
        words("details-context", cx),
        ["27% used \u{b7} 109.9k / 400k"]
    );
}

/// The card's menu chooses among its groups, and `Choose what to show`
/// at its foot opens it: a card with every group hidden keeps that row,
/// and `Reset to default` brings the groups back.
#[gpui::test]
fn details_preferences_can_empty_and_restore_the_card(cx: &mut TestAppContext) {
    use ferrite_core::settings::{ContextCardItem, Settings};
    let (view, thread, cx) = solo("details-item-preferences", 2400., cx);
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    assert!(cx.debug_bounds("details-environment").is_some(), "Environment shows by default");
    view.update(cx, |view, cx| {
        view.change_settings(
            |settings| {
                for item in ContextCardItem::ALL {
                    settings.context_card_preferences.set(item, false);
                }
            },
            cx,
        );
    });
    tick(cx);
    assert!(cx.debug_bounds("details-environment").is_none());
    let choose = cx
        .debug_bounds("details-choose")
        .expect("an empty card can be refilled");
    cx.simulate_click(choose.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, _| {
        let menu = view.context_menu().unwrap();
        assert_eq!(menu.target, MenuTarget::Details(thread));
        let items: Vec<_> = menu.rows.iter().flatten().collect();
        let labels: Vec<_> = items.iter().map(|(item, _)| item.label.to_string()).collect();
        assert_eq!(
            labels,
            [
                "Environment and worktree",
                "Branch and pull request",
                "Changes",
                "Lineage",
                "Context window",
                "Machine load",
                "Reset to default",
            ],
            "a row for each group the card draws"
        );
        assert!(items[..6].iter().all(|(item, _)| !item.checked));
        assert!(!items[6].0.disabled);
        let saved = Settings::load(&view.prefs.dir).unwrap();
        assert!(ContextCardItem::ALL
            .into_iter()
            .all(|item| !saved.context_card_preferences.visible(item)));
    });
    let reset = cx.debug_bounds("context-menu-row-7").unwrap();
    cx.simulate_click(reset.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("details-environment").is_some());
    assert!(cx.debug_bounds("details-choose").is_some(), "the row stays at the foot");
    view.read_with(cx, |view, _| {
        let saved = Settings::load(&view.prefs.dir).unwrap();
        assert!(saved.context_card_preferences.is_default());
        assert!(!saved
            .context_card_preferences
            .visible(ContextCardItem::Context));
    });
}

/// Machine load is off until the card's menu shows it. Then it reads the
/// Thread's machine as the card opens and every 5 s, each part in the ink
/// of its pressure and memory as the shorter of itself and virtual memory;
/// a shut card reads nothing.
#[gpui::test]
fn machine_load_is_read_while_the_card_shows_it(cx: &mut TestAppContext) {
    use ferrite_core::machine_load::{Cpu, Disk, Gauge, MachineLoad, Pressure, MEMORY_GB};
    use ferrite_core::settings::ContextCardItem;
    let (view, _, cx) = solo("details-load", 1440., cx);
    let says = |percent: u8, view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        let gauge = |used, total, pressure| Some(Gauge { used: used * MEMORY_GB, total: total * MEMORY_GB, pressure });
        let load = MachineLoad {
            cpu: Some(Cpu { percent, tasks_per_core: Some(1.4), pressure: Some(Pressure::None) }),
            memory: gauge(58, 64, Pressure::Elevated),
            virtual_memory: gauge(92, 96, Pressure::Severe),
            disks: vec![Disk {
                name: Some("C:".into()),
                space: Gauge { used: 927_000_000_000, total: 931_000_000_000, pressure: Pressure::Severe },
            }],
            ..Default::default()
        };
        view.update(cx, |view, cx| {
            view.cockpit.update(cx, |cockpit, _| cockpit.fixture_machine_load(load));
        });
    };
    let words = |selector: &'static str, cx: &mut gpui::VisualTestContext| {
        cx.update(|window, _| window.debug_text(selector)).unwrap_or_default()
    };
    let wait = |cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_secs(5));
        tick(cx);
        tick(cx);
    };
    says(97, &view, cx);
    cx.simulate_keystrokes("cmd-shift-b");
    tick(cx);
    assert!(cx.debug_bounds("details-load-cpu").is_none(), "off by default");
    view.update(cx, |view, cx| {
        view.change_settings(
            |settings| settings.context_card_preferences.set(ContextCardItem::Load, true),
            cx,
        );
    });
    tick(cx);
    tick(cx);
    assert_eq!(words("details-load-cpu", cx), ["CPU", "97%"]);
    assert_eq!(words("details-load-memory", cx), ["Virtual memory", "92 / 96 GB"]);
    assert_eq!(words("details-load-disk", cx), ["Disk C:", "927 / 931 GB"]);
    let hovers = |selector: &'static str, cx: &mut gpui::VisualTestContext| {
        let row = cx.debug_bounds(selector).unwrap();
        super::machines::tooltip_at(cx, row.center()).unwrap_or_default()
    };
    assert_eq!(hovers("details-load-cpu", cx), "1.4 tasks per core, last minute");
    assert_eq!(
        hovers("details-load-memory", cx),
        "Memory 6.0 GB free \u{b7} Virtual memory 4.0 GB free"
    );
    says(12, &view, cx);
    wait(cx);
    assert_eq!(words("details-load-cpu", cx), ["CPU", "12%"]);
    cx.simulate_keystrokes("cmd-shift-b");
    wait(cx);
    assert!(cx.debug_bounds("details-load-cpu").is_none());
}

/// Lineage as the prototype draws it: a `Lineage · N running` head, a row
/// per running agent, then one per finished agent, newest first, each a
/// `ROW` high and its title cut on a whole line. A Subagent's card instead
/// leads back to its parent: a press on that row returns the Pane to Main.
#[gpui::test]
fn lineage_lists_running_agents_then_the_finished_ones(cx: &mut TestAppContext) {
    use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, AgentStatus, Subject};
    let (core, fake) = cockpit("details-lineage-rows", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(2400.), px(900.)));
    tick(cx);
    cx.simulate_keystrokes("cmd-shift-b");
    let emit = |event| {
        fake.streams.borrow()[0]
            .send(SessionEvent::Activity(event))
            .unwrap()
    };
    let key = |name: &str| AgentKey::new(Provider::Claude, "ui-fixture", name);
    for (name, status) in [
        ("Atlas", AgentStatus::Working),
        ("Birch", AgentStatus::Idle),
        ("Cedar", AgentStatus::Failed),
    ] {
        let mut info = AgentInfo::new(key(name));
        info.name = Some(name.into());
        info.parent = Some(Subject::Main);
        emit(ActivityEvent::Discovered(info));
        emit(ActivityEvent::Status {
            key: key(name),
            state: status,
        });
    }
    tick(cx);
    assert!(
        cx.debug_bounds("details-lineage-running-1").is_some(),
        "the head says how many run"
    );
    let row = |name: &str, cx: &mut gpui::VisualTestContext| {
        cx.debug_bounds(format!("details-lineage-agent-{name}").leak())
    };
    let rows: Vec<_> = ["Atlas", "Cedar", "Birch"]
        .into_iter()
        .map(|name| row(name, cx).unwrap_or_else(|| panic!("{name}'s row")))
        .collect();
    assert!(
        rows.windows(2).all(|pair| pair[0].top() < pair[1].top()),
        "the running agent first, then the finished ones, newest first"
    );
    assert_eq!(rows[0].size.height, px(ferrite_ui::theme::ROW));
    let title = cx.debug_bounds("details-lineage-title-Atlas").expect("its title");
    assert_eq!(title.size.height, px(ferrite_ui::theme::LH_SM), "a whole line box");

    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    cx.update(|window, app| {
        view.update(app, |view, cx| {
            view.select_subject(thread, Subject::Subagent(key("Atlas")), window, cx)
        })
    });
    tick(cx);
    assert!(
        row("Atlas", cx).is_none(),
        "a Subagent's card lists its own agents, not its siblings"
    );
    let parent = cx
        .debug_bounds("details-lineage-parent")
        .expect("a Subagent's card leads back to its parent");
    cx.simulate_click(parent.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(
        view.read_with(cx, |view, cx| view.panes[0].read(cx).is_main()),
        "the parent row returns the Pane to Main"
    );
    assert!(cx.debug_bounds("details-lineage-parent").is_none());
}

/// The finished agents page: six at first, then a `Show N more` row that
/// adds twelve a press, N never more than are left. The card grows with
/// each page, and a card opened afresh starts again at six.
#[gpui::test]
fn finished_agents_show_six_then_twelve_more_a_press(cx: &mut TestAppContext) {
    use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, AgentStatus, Subject};
    let (core, fake) = cockpit("details-lineage-pages", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(2400.), px(1400.)));
    tick(cx);
    cx.simulate_keystrokes("cmd-shift-b");
    let emit = |event| {
        fake.streams.borrow()[0]
            .send(SessionEvent::Activity(event))
            .unwrap()
    };
    for index in 0..20 {
        let key = AgentKey::new(Provider::Claude, "ui-fixture", &format!("a{index}"));
        let mut info = AgentInfo::new(key.clone());
        info.name = Some(format!("Agent{index:02}"));
        info.parent = Some(Subject::Main);
        emit(ActivityEvent::Discovered(info));
        emit(ActivityEvent::Status {
            key,
            state: AgentStatus::Idle,
        });
    }
    tick(cx);
    let height = |cx: &mut gpui::VisualTestContext| {
        f32::from(cx.debug_bounds("details-card").unwrap().size.height)
    };
    let shown = |cx: &mut gpui::VisualTestContext| {
        (0..20)
            .filter(|index| {
                let row: &'static str = format!("details-lineage-agent-Agent{index:02}").leak();
                cx.debug_bounds(row).is_some()
            })
            .count()
    };
    assert_eq!(shown(cx), 6, "the first page is six");
    let first = height(cx);
    let more = cx
        .debug_bounds("details-lineage-show-more-12")
        .expect("a row offers the next twelve");
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(shown(cx), 18, "a press shows twelve more");
    assert!(height(cx) > first, "the card grows with the page");
    let more = cx
        .debug_bounds("details-lineage-show-more-2")
        .expect("the row offers only what is left");
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(shown(cx), 20);
    assert!(cx.debug_bounds("details-lineage-show-more-2").is_none());

    let toggle = cx.debug_bounds("details-toggle").unwrap();
    for _ in 0..2 {
        cx.simulate_click(toggle.center(), gpui::Modifiers::none());
        tick(cx);
    }
    assert_eq!(shown(cx), 6, "a card opened afresh starts at six");
}

/// A Lineage row gives the Pane that agent's full chat.
#[gpui::test]
fn a_lineage_row_opens_its_agent_in_the_pane(cx: &mut TestAppContext) {
    use ferrite_core::activity::{
        ActivityEvent, AgentInfo, AgentKey, AgentStatus, Subject, TranscriptCoverage,
    };
    let (core, fake, _checkout) = bound_cockpit("details-lineage-open", Provider::Claude);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(2400.), px(900.)));
    tick(cx);
    cx.simulate_keystrokes("cmd-shift-b");
    let key = AgentKey::new(Provider::Claude, "ui-fixture", "toolu_a");
    let mut info = AgentInfo::new(key.clone());
    info.name = Some("Atlas".into());
    info.parent = Some(Subject::Main);
    info.coverage = TranscriptCoverage::Live;
    for event in [
        ActivityEvent::Discovered(info),
        ActivityEvent::Status {
            key: key.clone(),
            state: AgentStatus::Working,
        },
    ] {
        fake.streams.borrow()[0]
            .send(SessionEvent::Activity(event))
            .unwrap();
    }
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let tabs = panel_tabs(&view, thread, cx).0;
    let row = cx.debug_bounds("details-lineage-agent-Atlas").expect("the agent's row");
    cx.simulate_click(row.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.panes[0].read(cx).selected, Subject::Subagent(key.clone()));
    });
    assert_eq!(panel_tabs(&view, thread, cx).0, tabs, "no Panel tab opens for it");
}

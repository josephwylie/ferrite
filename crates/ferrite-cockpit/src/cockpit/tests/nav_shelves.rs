//! The nav's one list (ADR 0040): the shelves anchored at its foot, the
//! list's motion, the search row, the foot's undo notice and the
//! keyboard across the list.

use super::*;

fn sorted_threads(core: &Cockpit) -> Vec<ThreadKey> {
    let mut threads = core.threads();
    threads.sort();
    threads
}

fn card(thread: ThreadKey) -> &'static str {
    format!("nav-thread-{}", thread.thread().get()).leak()
}

/// The shelves sit at the list's foot over the nav's foot, folded at
/// first, each header counting its Threads; a folded shelf still draws
/// the shown Thread's row; a press opens it, and the fold is kept in the
/// settings.
#[gpui::test]
fn the_shelves_are_anchored_over_the_foot_and_keep_their_fold(cx: &mut TestAppContext) {
    let (mut core, _fake) = cockpit("nav-shelves", 4);
    let threads = sorted_threads(&core);
    core.park(threads[0]).now().unwrap();
    core.park(threads[1]).now().unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);

    let header = cx.debug_bounds("nav-shelf-parked").expect("the Parked shelf");
    assert_eq!(header.size.height, px(ferrite_ui::theme::ROW), "the prototype's `.shelf`");
    let foot = cx.debug_bounds("nav-foot").expect("the foot");
    assert!(
        foot.top() - header.bottom() < px(ferrite_ui::theme::BAR),
        "anchored over the foot: {header:?} {foot:?}"
    );
    let live = cx.debug_bounds(card(threads[2])).expect("a card");
    assert!(live.bottom() < header.top(), "the cards stack from the top");
    assert!(
        cx.debug_bounds("nav-shelf-working").is_none(),
        "an empty shelf draws nothing"
    );
    assert!(cx.debug_bounds(card(threads[0])).is_none(), "folded at first");
    view.read_with(cx, |view, _| {
        assert!(view.prefs.settings.open_shelves.is_empty())
    });

    cx.simulate_click(header.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds(card(threads[0])).is_some(), "open");
    view.read_with(cx, |view, _| {
        assert_eq!(view.prefs.settings.open_shelves, [nav::Shelf::Parked]);
    });
}

/// A folded shelf keeps the shown Thread's row: a snoozed Thread on the
/// board stays in the list under its folded header.
#[gpui::test]
fn a_folded_shelf_still_shows_the_shown_threads_row(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("nav-shelf-shown", 3);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    tick(cx);
    let (shown, other) = view.update(cx, |view, cx| {
        let shown = view.focused_thread(cx).expect("a shown Thread");
        let other = view
            .cockpit
            .read(cx)
            .threads()
            .into_iter()
            .find(|thread| *thread != shown)
            .unwrap();
        let later = ferrite_core::clock::system_time() + Duration::from_secs(3600);
        view.snooze_thread(shown, Some(later), cx);
        view.snooze_thread(other, Some(later), cx);
        (shown, other)
    });
    tick(cx);
    assert!(cx.debug_bounds("nav-shelf-snoozed").is_some());
    assert!(cx.debug_bounds(card(shown)).is_some(), "the shown row stays");
    assert!(cx.debug_bounds(card(other)).is_none(), "the rest fold away");
}

/// The Parked shelf draws four rows, then `Show 25 more`.
#[gpui::test]
fn the_parked_shelf_shows_four_then_twenty_five_more(cx: &mut TestAppContext) {
    let (mut core, _fake) = cockpit("nav-parked-pages", 13);
    let threads = sorted_threads(&core);
    for thread in &threads[1..] {
        core.park(*thread).now().unwrap();
    }
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(2400.)));
    view.update(cx, |view, cx| {
        view.set_shelf_open(nav::Shelf::Parked, true, cx)
    });
    tick(cx);
    let drawn = |cx: &mut gpui::VisualTestContext| {
        threads[1..]
            .iter()
            .filter(|thread| cx.debug_bounds(card(**thread)).is_some())
            .count()
    };
    assert_eq!(drawn(cx), 4);
    let more = cx.debug_bounds("nav-parked-more").expect("Show 25 more");
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(drawn(cx), 12, "all twelve");
    assert!(cx.debug_bounds("nav-parked-more").is_none());
}

/// The list's motion (T3's FLIP): a card the list re-sorts slides from
/// where it was over 150ms — part way at 75ms — and one that leaves is
/// drawn as a ghost until its fade ends.
#[gpui::test]
fn a_resorted_card_slides_and_a_parked_one_leaves_a_ghost(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (core, fake) = cockpit("nav-flip", 3);
    let threads = sorted_threads(&core);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(900.)));
    tick(cx);
    let mover = threads[2];
    let moving = mover;
    let travel = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let now = cx.background_executor().now();
            view.nav_view
                .read(cx)
                .motion
                .borrow()
                .offset(ferrite_nav::view::NavKey::Listed(moving), now)
        })
    };
    leap(cx, Duration::from_millis(400));
    assert_eq!(travel(&view, cx), None, "at rest");

    fake.streams.borrow()[2].send(decision("perm_flip")).unwrap();
    tick(cx);
    let first = travel(&view, cx).expect("it travels");
    assert_eq!(
        view.read_with(cx, |view, cx| view.nav_state(cx).active[0].key.thread()),
        mover.thread(),
        "a request lifts it to the top"
    );
    assert!(first > 0.0, "from below, where it was: {first}");
    step(cx, 40);
    let mid = travel(&view, cx).expect("still on its way at 75ms");
    assert!(0.0 < mid && mid < first, "part way: {first} then {mid}");
    leap(cx, Duration::from_millis(400));
    assert_eq!(travel(&view, cx), None, "landed");

    view.update(cx, |view, cx| view.park_listed(&[threads[0]], cx));
    tick(cx);
    view.read_with(cx, |view, cx| {
        let now = cx.background_executor().now();
        assert!(
            view.nav_view.read(cx).motion.borrow().ghost_count(now) > 0,
            "its card leaves as a ghost"
        )
    });
    leap(cx, Duration::from_millis(400));
    view.read_with(cx, |view, cx| {
        let now = cx.background_executor().now();
        assert_eq!(view.nav_view.read(cx).motion.borrow().ghost_count(now), 0, "and goes")
    });
}

/// Typing in the search row replaces the list with its results: a row
/// per title that holds the words, ↓ and ⏎ open one, and with no match
/// `No threads found`. Esc clears the field and brings the list back.
#[gpui::test]
fn the_search_row_replaces_the_list_with_its_results(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (core, _fake) = cockpit("nav-search", 3);
    let threads = sorted_threads(&core);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    tick(cx);
    let field = cx.debug_bounds("nav-search").expect("the field");
    assert_eq!(field.size.height, px(ferrite_ui::theme::CTL));
    assert!(cx.debug_bounds("nav-search-placeholder").is_some(), "Search");
    for button in ["nav-filter", "nav-add-project", "nav-new-thread"] {
        let bounds = cx.debug_bounds(button).expect(button);
        assert_eq!(bounds.size.height, px(ferrite_ui::theme::CTL));
    }
    let name = "Needle in the nav";
    view.update(cx, |view, cx| {
        view.cockpit.update(cx, |cockpit, _| cockpit.rename_thread(threads[1], name).now().unwrap());
        view.facts.renamed(view.cockpit.read(cx), threads[1]);
        view.refresh_names(cx);
        cx.notify();
    });
    tick(cx);

    cx.simulate_click(field.center(), gpui::Modifiers::none());
    tick(cx);
    cx.simulate_input("needle");
    tick(cx);
    let typed = view.read_with(cx, |view, cx| view.nav_view.read(cx).search.read(cx).text().to_string());
    assert!(cx.debug_bounds("nav-results").is_some(), "the results; typed {typed:?}");
    let result: &'static str = format!("nav-result-{}", threads[1].thread().get()).leak();
    let row = cx.debug_bounds(result).expect("its row");
    assert_eq!(row.size.height, px(ferrite_ui::theme::ROW), "a row's height");
    assert!(cx.debug_bounds(card(threads[0])).is_none(), "in the list's place");

    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(
        view.read_with(cx, |view, cx| view.focused_thread(cx)),
        Some(threads[1])
    );
    assert!(cx.debug_bounds("nav-results").is_none(), "cleared on open");

    cx.simulate_click(field.center(), gpui::Modifiers::none());
    cx.simulate_input("nothing-is-called-this");
    tick(cx);
    assert!(cx.debug_bounds("nav-no-results").is_some(), "No threads found");
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(cx.debug_bounds("nav-no-results").is_none());
    assert!(cx.debug_bounds(card(threads[0])).is_some(), "the list is back");
}

/// ↓ in the search field highlights a Thread, not a place: when a live
/// update moves it, the highlight stays on it and ⏎ opens it, never the
/// Thread that took its place.
#[gpui::test]
fn the_search_highlight_follows_its_thread_through_live_updates(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (core, _fake) = cockpit("nav-search-live", 3);
    let threads = sorted_threads(&core);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    view.update(cx, |view, cx| {
        for (n, thread) in threads.iter().enumerate() {
            view.cockpit.update(cx, |cockpit, _| cockpit.rename_thread(*thread, &format!("Needle {n}")).now().unwrap());
            view.facts.renamed(view.cockpit.read(cx), *thread);
        }
        view.refresh_names(cx);
        cx.notify();
    });
    tick(cx);
    let field = cx.debug_bounds("nav-search").expect("the field");
    cx.simulate_click(field.center(), gpui::Modifiers::none());
    tick(cx);
    cx.simulate_input("needle");
    cx.simulate_keystrokes("down");
    tick(cx);

    let results = |view: &CockpitView, cx: &gpui::App| {
        let state = view.nav_state(cx);
        view.nav_view.read(cx).search_matches(&state, cx).iter().map(|row| row.key).collect::<Vec<_>>()
    };
    let (order, lit) = view.read_with(cx, |view, cx| {
        (results(view, cx), view.nav_view.read(cx).search_pick.get())
    });
    assert_eq!(order.len(), 3);
    assert_eq!(lit, Some(order[1]), "↓ lit the second result");

    view.update(cx, |view, cx| view.park_listed(&[order[0]], cx));
    tick(cx);
    let after = view.read_with(cx, |view, cx| results(view, cx));
    assert_ne!(after[1], order[1], "the live update moved the highlighted Thread");

    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(
        view.read_with(cx, |view, cx| view.focused_thread(cx)),
        Some(order[1]),
        "⏎ opens the Thread that was highlighted"
    );
}

/// The foot: Settings, Pull requests and Usage, `CTL` squares; a Park stands
/// the undo notice in the free middle, and ⌘Z (the list holding the
/// keys) revives what it parked.
#[gpui::test]
fn the_foot_offers_undo_for_a_park(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (core, _fake) = cockpit("nav-undo", 3);
    let threads = sorted_threads(&core);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    tick(cx);
    for button in ["nav-settings", "nav-pull-requests", "nav-usage"] {
        let bounds = cx.debug_bounds(button).expect(button);
        assert_eq!(bounds.size.height, px(ferrite_ui::theme::CTL));
    }
    assert!(cx.debug_bounds("nav-undo-notice").is_none());
    view.update(cx, |view, cx| view.park_listed(&[threads[1]], cx));
    tick(cx);
    // Faded in, it names the key it is bound to.
    cx.executor()
        .advance_clock(Duration::from_millis(ferrite_ui::theme::MOTION_UNDO_NOTICE.ms));
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    let chord = if cfg!(target_os = "macos") { "⌘Z" } else { "⌃Z" };
    let words = cx.update(|window, _| window.debug_text("nav-undo-notice"));
    let words: Vec<String> = words.expect("the notice").iter().map(ToString::to_string).collect();
    assert_eq!(words, ["Parked".to_string(), "Undo".into(), chord.into()]);
    view.read_with(cx, |view, _| {
        assert!(view.facts.parked().contains(&threads[1]))
    });

    cx.simulate_keystrokes("cmd-shift-e cmd-z");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.facts.parked().is_empty(), "⌘Z revived it");
        assert!(view.nav_view.read(cx).undo.is_none());
    });
    assert!(cx.debug_bounds("nav-undo-notice").is_none());

    view.update(cx, |view, cx| view.park_listed(&[threads[1]], cx));
    tick(cx);
    leap(cx, Duration::from_millis(ferrite_ui::theme::NAV_UNDO_SHOWN_MS + 100));
    assert!(cx.debug_bounds("nav-undo-notice").is_none(), "it fades and goes");
}

/// The list's keyboard: Home and End reach its ends, ⏎ on a shelf's
/// header opens it, and ⌘W parks the cursor's Thread, the cursor going
/// with it into the Parked shelf.
#[gpui::test]
fn the_keyboard_walks_the_list_and_follows_a_parked_thread(cx: &mut TestAppContext) {
    bind_production_keys(cx);
    let (mut core, _fake) = cockpit("nav-keys-list", 3);
    let threads = sorted_threads(&core);
    core.park(threads[0]).now().unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    tick(cx);
    let cursor = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.nav_view.read(cx).cursor.clone().map(|cursor| cursor.item)
        })
    };
    cx.simulate_keystrokes("cmd-shift-e end");
    tick(cx);
    assert_eq!(
        cursor(&view, cx),
        Some(nav::NavItem::Shelf(nav::Shelf::Parked)),
        "End: the last row, the folded shelf's header"
    );
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(view.read_with(cx, |view, _| view.shelf_open(nav::Shelf::Parked)));
    cx.simulate_keystrokes("home");
    tick(cx);
    let first = cursor(&view, cx);
    assert!(matches!(first, Some(nav::NavItem::Thread(_))), "{first:?}");
    let Some(nav::NavItem::Thread(thread)) = first else {
        unreachable!()
    };
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.facts.parked().contains(&thread), "⌘W parked it");
        assert_eq!(
            view.nav_view.read(cx).cursor.clone().map(|cursor| cursor.item),
            Some(nav::NavItem::Thread(thread)),
            "the cursor follows it"
        );
        assert!(view.nav_state(cx).parked.iter().any(|row| row.key == thread));
    });
    for key in ["shift-f10", "menu"] {
        cx.simulate_keystrokes(key);
        tick(cx);
        let target = view.read_with(cx, |view, _| view.context_menu().map(|menu| menu.target));
        assert_eq!(target, Some(MenuTarget::Thread(thread)), "{key} opens the cursor's menu");
        view.update(cx, |view, cx| {
            view.close_popup(cx);
        });
        tick(cx);
    }
}

/// The Filter menu lists every Project to filter by, and nothing else.
#[gpui::test]
fn the_filter_menu_scopes_a_project(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("nav-filter", 3);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    tick(cx);
    let button = cx.debug_bounds("nav-filter").expect("Filter");
    cx.simulate_mouse_down(button.center(), gpui::MouseButton::Left, gpui::Modifiers::none());
    tick(cx);
    let project = view.read_with(cx, |view, _| {
        let menu = view.context_menu().expect("its menu");
        assert_eq!(menu.target, MenuTarget::NavFilter);
        let verbs: Vec<MenuVerb> = menu.rows.iter().flatten().map(|(_, verb)| *verb).collect();
        assert_eq!(verbs[0], MenuVerb::FilterProject(None), "All projects");
        let project = verbs
            .iter()
            .find_map(|verb| match verb {
                MenuVerb::FilterProject(Some(project)) => Some(*project),
                _ => None,
            })
            .expect("a Project");
        assert!(
            verbs.iter().all(|verb| matches!(verb, MenuVerb::FilterProject(_))),
            "Projects only: {verbs:?}"
        );
        project
    });
    view.update_in(cx, |view, window, cx| {
        view.run_menu_verb(MenuTarget::NavFilter, MenuVerb::FilterProject(Some(project)), window, cx);
        assert_eq!(view.nav_filter, Some(project));
    });
}

/// #231's route reveal: when the shown Thread changes — from the board,
/// the palette, a toast — its card scrolls into view, not only when the
/// keyboard's cursor moves.
#[gpui::test]
fn the_shown_threads_card_scrolls_into_view(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("nav-route-reveal", 24);
    let threads = sorted_threads(&core);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(420.)));
    tick(cx);
    let list = cx.debug_bounds("nav-list").expect("the list");
    let last = *threads.last().unwrap();
    let before = cx.debug_bounds(card(last)).expect("drawn, clipped");
    assert!(before.top() > list.bottom(), "the premise: below the fold");
    view.update(cx, |view, cx| view.focus_thread(last, cx));
    tick(cx);
    tick(cx);
    let after = cx.debug_bounds(card(last)).unwrap();
    assert!(
        after.top() >= list.top() && after.bottom() <= list.bottom() + px(1.0),
        "scrolled into view: {after:?} in {list:?}"
    );
}

/// A card under the pointer shows its detail to its right, 4px away, its
/// head on the row's line and at most `DETAILS_W` wide, its pull request
/// under a rule; with its Snooze menu open it shows none.
#[gpui::test]
fn a_hovered_card_shows_its_detail_card(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("nav-hover-card", 2);
    let threads = sorted_threads(&core);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    view.update(cx, |view, cx| {
        let pr = ferrite_core::pull_request::PullRequest {
            number: 415,
            state: ferrite_core::pull_request::PrState::Open,
            draft: false,
            url: None,
            title: Some("Thread cards in the nav".into()),
            checks: None,
            runs: Vec::new(),
            conflicting: false,
        };
        view.facts.pr_answered(threads[0], Some(pr));
        cx.notify();
    });
    tick(cx);
    assert!(cx.debug_bounds("nav-hover-card").is_none(), "none at rest");

    let row = cx.debug_bounds(card(threads[0])).expect("its card");
    cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
    tick(cx);
    let detail = cx.debug_bounds("nav-hover-card").expect("its detail");
    assert!(
        (detail.left() - row.right() - px(4.)).abs() <= px(0.5),
        "{detail:?} right of {row:?}"
    );
    assert!(
        (detail.top() + px(ferrite_ui::theme::S2) - row.top()).abs() <= px(0.5),
        "its head on the row's line"
    );
    assert!(detail.size.width <= px(ferrite_ui::theme::DETAILS_W));
    let prs = cx
        .debug_bounds("nav-hover-card-prs")
        .expect("its pull request");
    assert!(
        prs.bottom() <= detail.bottom(),
        "inside the card, at its foot"
    );

    view.update(cx, |view, cx| {
        view.open_context_menu(MenuTarget::Snooze(threads[0]), row.center(), cx)
    });
    tick(cx);
    assert!(
        cx.debug_bounds("nav-hover-card").is_none(),
        "not with its Snooze menu open"
    );
}

/// A parked row is one `ROW` line; under the pointer its age gives way
/// to Revive.
#[gpui::test]
fn a_parked_rows_age_gives_way_to_revive(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (mut core, _fake) = cockpit("nav-shelved-hover", 2);
    let threads = sorted_threads(&core);
    core.park(threads[0]).now().unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    view.update(cx, |view, cx| {
        view.set_shelf_open(nav::Shelf::Parked, true, cx)
    });
    for _ in 0..3 {
        cx.executor()
            .advance_clock(Duration::from_millis(ferrite_ui::theme::MOTION_FOLD.ms));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
    let parked = threads[0];
    let row = cx.debug_bounds(card(parked)).expect("its row");
    assert_eq!(row.size.height, px(ferrite_ui::theme::ROW));
    assert!(nav::testing::drawn_row(parked).is_some_and(|row| !row.actions), "its age at rest");
    let revive: &'static str = format!("nav-revive-{}", parked.thread().get()).leak();
    assert!(cx.debug_bounds(revive).is_none(), "no Revive at rest");

    cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    assert!(nav::testing::drawn_row(parked).is_some_and(|row| row.actions));
    assert!(cx.debug_bounds(revive).is_some(), "Revive in the age's place");
}

/// A window resize is not a change to the list: a shelf's rows stay under
/// their header, which is anchored over the foot, rather than travel.
#[gpui::test]
fn a_resize_does_not_send_shelf_rows_travelling(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (mut core, _fake) = cockpit("nav-resize", 4);
    let threads = sorted_threads(&core);
    core.park(threads[0]).now().unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(600.)));
    tick(cx);
    view.update(cx, |view, cx| view.set_shelf_open(nav::Shelf::Parked, true, cx));
    tick(cx);
    leap(cx, Duration::from_millis(400));
    let key = ferrite_nav::view::NavKey::Shelved(threads[0]);
    let travel = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let now = cx.background_executor().now();
            view.nav_view.read(cx).motion.borrow().offset(key, now)
        })
    };
    assert_eq!(travel(&view, cx), None, "at rest");

    cx.simulate_resize(gpui::size(px(1000.), px(900.)));
    tick(cx);
    assert_eq!(travel(&view, cx), None, "the row lands with its header");
    let header = cx.debug_bounds("nav-shelf-parked").unwrap();
    let row = cx.debug_bounds(card(threads[0])).unwrap();
    assert!(row.top() >= header.bottom(), "under its header: {row:?} {header:?}");
}

/// Rename from a Parked or a Snoozed row's menu draws the editor in that
/// row, on the title, and Enter saves it.
#[gpui::test]
fn rename_on_a_slim_row_draws_the_editor(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys([KeyBinding::new("enter", Submit, None)]));
    let (mut core, _fake) = cockpit("nav-slim-rename", 3);
    let threads = sorted_threads(&core);
    core.park(threads[0]).now().unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    view.update(cx, |view, cx| {
        view.set_shelf_open(nav::Shelf::Parked, true, cx);
        let later = ferrite_core::clock::system_time() + Duration::from_secs(3600);
        view.snooze_thread(threads[1], Some(later), cx);
        view.set_shelf_open(nav::Shelf::Snoozed, true, cx);
    });
    tick(cx);
    for (at, thread) in [("Parked", threads[0]), ("Snoozed", threads[1])] {
        view.update(cx, |view, cx| view.open_context_menu(MenuTarget::Thread(thread), gpui::point(px(10.), px(10.)), cx));
        tick(cx);
        let rename = view.read_with(cx, |view, cx| {
            view.context_rows(MenuTarget::Thread(thread), cx)
                .iter()
                .position(|row| matches!(row, Some((_, verb)) if *verb == MenuVerb::Rename))
                .expect("the menu offers Rename")
        });
        view.update_in(cx, |view, window, cx| view.press_menu_row(rename, window, cx));
        tick(cx);
        assert!(
            cx.debug_bounds("rename-field").is_some(),
            "{at}: the rename field is drawn in the row"
        );
        let editor = view.read_with(cx, |view, _| view.rename.shown().unwrap().1.clone());
        editor.update(cx, |editor, cx| editor.set(format!("{at} renamed"), cx));
        cx.simulate_keystrokes("enter");
        tick(cx);
        assert!(cx.debug_bounds("rename-field").is_none(), "{at}: it closed");
        view.read_with(cx, |view, _| {
            assert_eq!(view.facts.name(thread).as_ref(), format!("{at} renamed"));
        });
    }
}

/// A row's rename field takes its title's place: the words keep the
/// title's left edge, the field's box hung `S4` past it into the row's
/// gap, `CTL` high on the row's line.
#[gpui::test]
fn a_rename_field_keeps_its_titles_place(cx: &mut TestAppContext) {
    use ferrite_ui::theme::{CTL, S4};
    let (core, _fake) = cockpit("nav-rename-place", 2);
    let thread = sorted_threads(&core)[0];
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    tick(cx);
    let row = cx.debug_bounds(card(thread)).expect("its row");
    let title = format!("nav-title-{}", thread.thread().get()).leak();
    let title = cx.debug_bounds(title).expect("its title");
    view.update(cx, |view, cx| view.open_context_menu(MenuTarget::Thread(thread), row.center(), cx));
    tick(cx);
    let rename = view.read_with(cx, |view, cx| {
        view.context_rows(MenuTarget::Thread(thread), cx)
            .iter()
            .position(|row| matches!(row, Some((_, verb)) if *verb == MenuVerb::Rename))
            .expect("the menu offers Rename")
    });
    view.update_in(cx, |view, window, cx| view.press_menu_row(rename, window, cx));
    tick(cx);
    let field = cx.debug_bounds("rename-field").expect("the field");
    assert_eq!(field.left() + px(S4), title.left(), "its words on the title's edge");
    assert_eq!(field.size.height, px(CTL));
    assert!((field.center().y - row.center().y).abs() <= px(0.5), "on the row's line");
}

/// A shelf's body folds open and shut over `MOTION_FOLD`: the heading
/// above it moves continuously, a reversal turns round from the frame on
/// screen, and the shown Thread's row stays where it is.
#[gpui::test]
fn a_shelf_folds_and_turns_round_from_where_it_is(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (mut core, _fake) = cockpit("nav-shelf-fold", 4);
    let threads = sorted_threads(&core);
    core.park(threads[0]).now().unwrap();
    core.park(threads[1]).now().unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    let top = |cx: &mut gpui::VisualTestContext| {
        f32::from(cx.debug_bounds("nav-shelf-parked").unwrap().top())
    };
    let live = cx.debug_bounds(card(threads[2])).unwrap();
    let step = |ms: u64, cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    };
    let folded = top(cx);
    let header = cx.debug_bounds("nav-shelf-parked").unwrap();
    cx.simulate_click(header.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    step(20, cx);
    step(20, cx);
    let part = top(cx);
    assert!(part < folded, "opening lifts the heading: {part} < {folded}");
    step(ferrite_ui::theme::MOTION_FOLD.ms, cx);
    step(16, cx);
    let open = top(cx);
    assert!(open < part, "and settles higher: {open} < {part}");
    let header = cx.debug_bounds("nav-shelf-parked").unwrap();
    cx.simulate_click(header.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    step(20, cx);
    step(20, cx);
    let closing = top(cx);
    assert!(closing > open && closing < folded, "closing: {closing}");
    let header = cx.debug_bounds("nav-shelf-parked").unwrap();
    cx.simulate_click(header.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    step(1, cx);
    assert!(
        (top(cx) - closing).abs() < 12.0,
        "a reversal starts from the frame on screen: {} from {closing}",
        top(cx)
    );
    step(ferrite_ui::theme::MOTION_FOLD.ms, cx);
    step(16, cx);
    assert_eq!(top(cx), open, "and opens fully");
    assert_eq!(
        cx.debug_bounds(card(threads[2])).unwrap().top(),
        live.top(),
        "a live card above does not move"
    );
}

/// With motion reduced a shelf opens and shuts in the click's own frame.
#[gpui::test]
fn a_shelf_snaps_when_motion_is_reduced(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (mut core, _fake) = cockpit("nav-shelf-reduced", 4);
    let threads = sorted_threads(&core);
    core.park(threads[0]).now().unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    cx.update(|_, cx| cx.set_reduce_motion(true));
    tick(cx);
    let header = cx.debug_bounds("nav-shelf-parked").unwrap();
    cx.simulate_click(header.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    let row = cx.debug_bounds(card(threads[0])).expect("open at once");
    assert!(
        cx.debug_bounds("nav-shelf-parked").unwrap().bottom() <= row.top() + px(1.),
        "the row sits in its place under the heading"
    );
}

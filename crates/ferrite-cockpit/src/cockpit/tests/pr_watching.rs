//! A watched PR in the details card (ADR 0046): T3's eye beside its checks
//! while the Server watches it, a press on it that only stops the watch,
//! and the palette's `Stop watching PR`. The watch reaches the window as
//! the Server's digest does (`Operator::hear_watch`).
use super::forge::{pr48, says};
use super::operator::{Operator, COMPOSER};
use super::*;
use ferrite_core::pull_request::{Target, WatchFact};

/// A launch on one Thread whose branch the forge says is open PR #48,
/// `width` wide; and that Thread.
fn on_pr(name: &str, width: f32, cx: &mut TestAppContext) -> (Operator, Fake, ThreadKey) {
    let folder = plain_folder(name);
    let (mut core, fake) = cockpit_in(name, 1, &folder);
    core.fixture_forge(folder, says(pr48()));
    let thread = core.threads()[0];
    let mut op = Operator::open(cx, core, &fake);
    op.resize(width, 900.);
    op.until(|op| op.shows("panel-pr"));
    (op, fake, thread)
}

/// The palette's rows, by their words, with `typed` in its field; shut
/// again.
fn palette(op: &mut Operator, typed: &str) -> Vec<String> {
    op.press("cmd-k");
    op.type_text(typed);
    let rows: Vec<String> = op
        .all("palette-row-")
        .iter()
        .map(|row| op.text(row).join(" "))
        .collect();
    op.press("escape");
    rows
}

fn offers(op: &mut Operator, command: &str) -> bool {
    palette(op, command).iter().any(|row| row.starts_with(command))
}

fn watch_48() -> Target {
    Target::of_url("https://github.com/o/r/pull/48").unwrap()
}

/// The line under the transcript, as drawn; `None` when none is.
fn background(op: &mut Operator) -> Option<String> {
    op.shows("background-work-line")
        .then(|| op.text("background-work-line").remove(0))
}

#[gpui::test]
fn the_eye_shows_while_the_pr_is_watched_and_its_press_stops_the_watch(cx: &mut TestAppContext) {
    let (mut op, _fake, thread) = on_pr("pr-watch-eye", 1440., cx);
    op.press("cmd-shift-b");
    assert!(op.shows("details-card"), "the card is open");
    assert!(!op.shows("details-pr-watch"), "nobody watches the PR yet");
    assert!(!offers(&mut op, "Stop watching PR"));

    let mut fact = WatchFact::default();
    fact.watch(watch_48(), None, Some(true), 0);
    op.hear_watch(thread, fact);
    op.until(|op| op.shows("details-pr-watch"));
    assert!(offers(&mut op, "Stop watching PR"));
    assert!(
        !offers(&mut op, "Watch PR for changes"),
        "no Server runs a watcher for this window: none can start"
    );

    op.click("details-pr-watch");
    op.until(|op| !op.shows("details-pr-watch"));
    assert!(!offers(&mut op, "Stop watching PR"));
    assert!(
        !op.shows("pr-header"),
        "the press only stopped the watch: the PR did not open"
    );
}

/// A watch is background work (T3's `Watching pull request #N`): while it
/// holds, the Thread is on the Working shelf and its line waits on it;
/// once every check finished it still runs, holding nothing, unless it
/// waits for the merge.
#[gpui::test]
fn a_watch_holds_the_thread_working_while_checks_run_or_until_merged(cx: &mut TestAppContext) {
    use ferrite_core::pull_request::Until;
    let (mut op, _fake, thread) = on_pr("pr-watch-working", 1900., cx);
    let seen = |op: &mut Operator| (op.shows("nav-shelf-working-label"), background(op));
    assert_eq!(seen(&mut op), (false, None), "the premise: at rest");

    let mut fact = WatchFact::default();
    fact.watch(watch_48(), None, Some(true), 0);
    op.hear_watch(thread, fact.clone());
    assert_eq!(
        seen(&mut op),
        (true, Some("Waiting \u{b7} Watching pull request #48".into())),
        "checks run on the head"
    );

    let mut cursor = fact.on[0].cursor.clone();
    cursor.checks_pending = false;
    fact.advance("o/r", 48, 0, cursor);
    op.hear_watch(thread, fact.clone());
    assert_eq!(
        seen(&mut op),
        (false, Some("Running \u{b7} Watching pull request #48".into())),
        "every check finished: the watch goes on, holding nothing"
    );

    fact.watch(watch_48(), Some(Until::Merged), None, 0);
    op.hear_watch(thread, fact.clone());
    assert!(seen(&mut op).0, "until merged, it holds whatever the checks say");

    fact.end("o/r", 48, None, None);
    op.hear_watch(thread, fact);
    assert_eq!(seen(&mut op), (false, None), "an ended watch is no work");
}

/// Escape is T3's Stop, which a thread takes only while a turn runs
/// (`canInterruptRunningThread`): mid-turn it stops the turn and, with it,
/// every watch, waking nothing; with no turn running it sends nothing, and
/// a watch goes on.
#[gpui::test]
fn escape_ends_a_watch_only_with_the_turn_it_stops(cx: &mut TestAppContext) {
    let (mut op, fake, thread) = on_pr("pr-watch-escape", 1000., cx);
    let mut fact = WatchFact::default();
    fact.watch(watch_48(), None, Some(false), 0);
    op.hear_watch(thread, fact);
    let watched = |op: &mut Operator| {
        background(op).is_some_and(|line| line.contains("Watching pull request #48"))
    };
    assert!(watched(&mut op), "the premise: watched, at rest");

    op.click(COMPOSER);
    op.press("escape");
    assert_eq!(*fake.interrupts.borrow(), 0, "nothing runs: nothing to stop");
    assert!(watched(&mut op), "the watch goes on");

    op.click(COMPOSER);
    op.type_text("go");
    op.press("enter");
    op.hear(SessionEvent::TextDelta { text: "working".into() });
    op.press("escape");
    assert_eq!(*fake.interrupts.borrow(), 1, "the turn is stopped");
    assert!(!watched(&mut op), "and its watches with it");
}

mod inside {
    use super::*;

    fn palette(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.palette_command_rows(window, cx)
                    .into_iter()
                    .map(|row| row.name.to_string())
                    .collect()
            })
        })
    }

    /// A watch that holds nothing (every check finished) brings no message
    /// after its digest. When that digest lands while the window acts — every
    /// two seconds it tells its Server what git listed — the card, the palette,
    /// the PR menu and the background line still read it, together.
    /// Inside: the window's own act, its git listing told to the Server
    /// every two seconds, is staged by hand: a test checkout has no git
    /// for the window to list.
    #[gpui::test]
    fn a_watch_whose_digest_lands_while_the_window_acts_still_reaches_the_card(cx: &mut TestAppContext) {
        let folder = plain_folder("pr-watch-acted");
        let (mut core, _fake) = cockpit_in("pr-watch-acted", 1, &folder);
        core.fixture_forge(folder, says(pr48()));
        bind_production_keys(cx);
        let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
        hold_nav_open(&view, cx);
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        tick(cx);
        let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
        until(cx, |cx| cx.debug_bounds("panel-pr").is_some());
        cx.simulate_keystrokes("cmd-shift-b");
        tick(cx);
        assert!(cx.debug_bounds("details-pr-watch").is_none(), "the premise: unwatched");
    
        let mut fact = WatchFact::default();
        let target = Target::of_url("https://github.com/o/r/pull/48").unwrap();
        fact.watch(target, None, Some(false), 0);
        view.update(cx, |view, cx| {
            view.cockpit.update(cx, |cockpit, _| {
                cockpit.fixture_pr_watch(thread, fact);
                cockpit.worktrees_listed(thread, vec![here()], std::time::Instant::now());
            })
        });
        until(cx, |cx| cx.debug_bounds("details-pr-watch").is_some());
        assert!(palette(&view, cx).contains(&"Stop watching PR".to_string()));
        let menu: Vec<String> = view.read_with(cx, |view, cx| {
            view.context_rows(MenuTarget::PrLink(thread), cx)
                .into_iter()
                .flatten()
                .map(|(item, _)| item.label.to_string())
                .collect()
        });
        assert!(menu.contains(&"Stop watching".to_string()), "{menu:?}");
        assert_eq!(background_title(cx).as_deref(), Some("Running \u{b7} Watching pull request #48"));
    }
}

//! ⌘{ / ⌘} and ⌘1…⌘9 walk the sidebar's Threads in the order it draws
//! them, one Thread on screen at a time.

use super::operator::Operator;
use super::*;

fn row(thread: ThreadKey) -> String {
    format!("nav-thread-{}", thread.thread().get())
}

/// The Threads the sidebar lists, top to bottom, as drawn.
fn listed(threads: &[ThreadKey], op: &mut Operator) -> Vec<ThreadKey> {
    let mut order: Vec<ThreadKey> = threads.iter().copied().filter(|thread| op.shows(&row(*thread))).collect();
    order.sort_by(|a, b| {
        if op.below(&row(*a), &row(*b)) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Less
        }
    });
    order
}

/// The Threads whose Pane is on screen.
fn shown(threads: &[ThreadKey], op: &mut Operator) -> Vec<ThreadKey> {
    threads
        .iter()
        .copied()
        .filter(|thread| op.shows(&format!("pane-root-{}", thread.thread().get())))
        .collect()
}

/// A window wide enough that the nav stands open beside the board.
fn opened(core: Cockpit, fake: &Fake, cx: &mut TestAppContext) -> Operator {
    let mut op = Operator::open(cx, core, fake);
    op.resize(1600., 900.);
    op
}

/// ⌘} shows the Thread listed under the one on screen, and wraps from the
/// last to the first; ⌘{ walks back up.
#[gpui::test]
fn cmd_brace_walks_the_sidebars_threads_in_its_order(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("thread-keys-walk", 3);
    let threads = core.threads();
    let mut op = opened(core, &fake, cx);
    let order = listed(&threads, &mut op);
    assert_eq!(order.len(), 3, "every Thread has a row");
    op.click(&row(order[0]));
    assert_eq!(shown(&threads, &mut op), [order[0]]);

    op.press("cmd-}");
    assert_eq!(shown(&threads, &mut op), [order[1]], "the next row's Thread");
    op.press("cmd-}");
    assert_eq!(shown(&threads, &mut op), [order[2]]);
    op.press("cmd-}");
    assert_eq!(shown(&threads, &mut op), [order[0]], "the last wraps to the first");

    op.press("cmd-{");
    assert_eq!(shown(&threads, &mut op), [order[2]], "and back up from the first");
    op.press("cmd-{");
    assert_eq!(shown(&threads, &mut op), [order[1]]);
}

/// ⌘2 shows the sidebar's second Thread; a digit past the list leaves the
/// screen as it is.
#[gpui::test]
fn a_cmd_digit_shows_the_sidebars_thread_at_that_place(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("thread-keys-digits", 3);
    let threads = core.threads();
    let mut op = opened(core, &fake, cx);
    let order = listed(&threads, &mut op);
    op.click(&row(order[0]));

    op.press("cmd-2");
    assert_eq!(shown(&threads, &mut op), [order[1]]);
    op.press("cmd-3");
    assert_eq!(shown(&threads, &mut op), [order[2]]);
    op.press("cmd-9");
    assert_eq!(shown(&threads, &mut op), [order[2]], "no ninth Thread: nothing moves");
}

/// A parked Thread's row is listed, but the walk steps over it: a key that
/// walks never spends a Session reviving one.
#[gpui::test]
fn the_walk_steps_over_a_parked_thread(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("thread-keys-parked", 3);
    let threads = core.threads();
    core.park(threads[1]).now().unwrap();
    let mut op = opened(core, &fake, cx);
    op.click("nav-shelf-parked");
    assert!(op.shows(&row(threads[1])), "the parked row is listed");
    let open = listed(&[threads[0], threads[2]], &mut op);
    op.click(&row(open[0]));

    for _ in 0..3 {
        op.press("cmd-}");
        assert_eq!(op.text("nav-shelf-parked-count"), ["1"], "still parked");
        assert!(op.below(&row(threads[1]), "nav-shelf-parked"), "its row stays on the shelf");
    }
    assert_eq!(shown(&threads, &mut op), [open[1]], "three steps over two Threads");
}

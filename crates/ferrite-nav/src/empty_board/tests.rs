use ferrite_ui::testing::{click, mount, shows};
use gpui::{Context, Entity, IntoElement, Render, TestAppContext, VisualTestContext};

use super::*;

/// A window drawing the empty board over its Threads (by number), keeping
/// the Threads a press opened.
struct Host {
    recent: Vec<u64>,
    opened: Vec<u64>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let recent = self
            .recent
            .iter()
            .map(|&number| RecentRow {
                thread: ThreadKey::fixture(1, number),
                name: format!("Thread {number}").into(),
                project: Some("ferrite".into()),
                age: Some("3m".into()),
            })
            .collect();
        let open = cx.listener(|host: &mut Self, thread: &ThreadKey, _, _| {
            host.opened.push(thread.thread().get());
        });
        div().size_full().flex().child(empty_board(recent, open, cx))
    }
}

fn open(recent: Vec<u64>, cx: &mut TestAppContext) -> (Entity<Host>, &mut VisualTestContext) {
    mount(cx, |_, _| Host {
        recent,
        opened: Vec::new(),
    })
}

/// R13: a press on a recent Thread asks the window to open that Thread.
#[gpui::test]
fn a_press_opens_its_thread(cx: &mut TestAppContext) {
    let (host, cx) = open(vec![3, 5], cx);
    click(cx, "empty-board-recent-5");
    click(cx, "empty-board-recent-3");
    assert_eq!(host.read_with(cx, |host, _| host.opened.clone()), [5, 3]);
}

/// It asks `What should we work on?` and lists the Threads it is given,
/// a row each, and nothing more.
#[gpui::test]
fn it_lists_the_threads_it_is_given(cx: &mut TestAppContext) {
    let (_host, cx) = open(vec![7], cx);
    assert!(shows(cx, "empty-board"));
    assert!(shows(cx, "start-hero"));
    assert!(shows(cx, "empty-board-recent-7"));
    assert!(!shows(cx, "empty-board-recent-8"));
}

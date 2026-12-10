//! The card that drops from a Thread's Pane head as a popup (ADR 0043): the
//! CI checks card. It gets no view (ADR 0041, What does not get a view):
//! what it shows is the Thread's pull request's checks, which the root
//! reads; the slot opens and closes it and the root hangs it under the
//! head. Here it is drawn from what was read.

use super::*;
use ferrite_core::pull_request::PullRequest;

/// The checks card: every run behind the header's rollup, grouped by the
/// workflow that owns it, each row with a log opening it among the
/// Thread's other browser tabs.
pub(super) fn checks_card(
    thread: ThreadKey,
    pr: &PullRequest,
    cx: &mut Context<CockpitView>,
) -> Stateful<Div> {
    let mut card = pane::checks_card().child(pane::checks_head(pr));
    let mut workflow: Option<Option<&str>> = None;
    for (index, run) in pr.runs.iter().enumerate() {
        let group = run.workflow.as_deref();
        if workflow != Some(group) {
            card = card.child(pane::checks_group(group, workflow.is_none()));
            workflow = Some(group);
        }
        let row = pane::check_row(index, run);
        card = card.child(match run.url.clone() {
            // Keep the run's log with the Thread's other browser tabs.
            Some(url) => row.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    view.browser_action(thread, ferrite_core::browser::Action::Open { url: url.clone() }, cx);
                    view.close_popup(cx);
                }),
            ),
            None => row,
        });
    }
    card.id("context-checks-card")
        .debug_selector(|| "context-checks-card".into())
}

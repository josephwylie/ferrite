//! A prompt stopped while box's disk still saves it (ADR 0009): no agent has
//! it, no turn runs, and the operator stops it all the same.

use super::*;
use ferrite_core::disk::slow;

/// Send two prompts to a Thread on box whose disk does not save the first,
/// `stop`, and let the disk go on. The second waits in the window for the
/// first, and goes to no agent without it.
fn stopped_during_its_save(name: &str, cx: &mut TestAppContext, stop: fn(&mut gpui::VisualTestContext)) {
    bind_production_keys(cx);
    let (mut core, _fake, machines, agents) = two_machines(name, 1);
    let theirs = open_on(&mut core, machines.held(1).unwrap());
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    cx.simulate_resize(gpui::size(px(1400.), px(900.)));
    until(cx, |cx| view.read_with(cx, |view, _| view.pane_for(theirs).is_some()));
    view.update(cx, |view, cx| view.focus_thread(theirs, cx));
    tick(cx);

    slow::spare_this_thread();
    slow::crash_after(Some(0));
    prompt(&view, theirs, "stop this", cx);
    until(cx, |cx| {
        view.read_with(cx, |view, cx| view.cockpit.read(cx).thread(theirs).is_some_and(|open| !open.queue().is_empty()))
    });
    prompt(&view, theirs, "and this", cx);
    assert_eq!(view.read_with(cx, |view, _| view.sends.on_the_way(theirs)), 2);
    stop(cx);
    let composer = view.read_with(cx, |view, cx| view.panes[view.index_of(PaneIdentity::Thread(theirs)).unwrap()].read(cx).composer.clone());
    until(cx, |cx| composer.read_with(cx, |composer, _| composer.text() == "stop this\n\nand this"));
    slow::crash_after(None);

    composer.update(cx, |composer, cx| composer.set(String::new(), cx));
    prompt(&view, theirs, "go on", cx);
    until(cx, |_| agents.sent("go on"));
    for stopped in ["stop this", "and this"] {
        assert!(!agents.sent(stopped), "{stopped:?} was stopped before its agent had it");
    }
    until(cx, |cx| view.read_with(cx, |view, _| view.sends.held(theirs) == 0));
    assert_eq!(composer.read_with(cx, |composer, _| composer.text().to_string()), "", "they came back once");
}

#[gpui::test]
fn escape_stops_a_prompt_during_its_save(cx: &mut TestAppContext) {
    stopped_during_its_save("stop-escape", cx, |cx| cx.simulate_keystrokes("escape"));
}

#[gpui::test]
fn the_stop_button_stops_a_prompt_during_its_save(cx: &mut TestAppContext) {
    stopped_during_its_save("stop-button", cx, |cx| {
        let stop = cx.debug_bounds("composer-stop").expect("a way to stop is in view");
        cx.simulate_click(stop.center(), gpui::Modifiers::none());
    });
}

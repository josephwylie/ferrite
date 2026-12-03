use super::*;
use crate::ferrite_update::State;
use ferrite_core::self_update::{Asset, Release, Staged};

fn staged(version: &str, notes: &str) -> Staged {
    serde_json::from_value(serde_json::json!({
        "version": version,
        "notes": notes,
        "installer": "ferrite.dmg",
    }))
    .unwrap()
}

/// The window's update made ready as a check and a download would.
fn make_ready(view: &mut CockpitView, version: &str) {
    assert!(view.ferrite_update.begin_check());
    let release = Release {
        version: version.into(),
        notes: String::new(),
        asset: Asset {
            name: "ferrite.dmg".into(),
            url: "https://example.invalid/ferrite.dmg".into(),
            sha256: "0".repeat(64),
        },
    };
    view.ferrite_update.checked(Ok(Some(release)));
    view.ferrite_update.downloaded(Ok(staged(version, "")));
}

/// The first launch of an installed release opens on its notes, once.
#[gpui::test]
fn whats_new_opens_on_the_first_frame(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("whats-new", 1);
    let prefs = Preferences {
        whats_new: Some(staged("0.5.0", "## What's Changed\n* Self-update")),
        ..Preferences::ephemeral()
    };
    let (view, cx) = add_cockpit_window(cx, |_, cx| {
        CockpitView::new_with_settings(core, Provider::Claude, prefs, cx)
    });
    cx.run_until_parked();
    assert!(cx.update(|window, cx| {
        use gpui::component::WindowExt as _;
        window.has_active_dialog(cx)
    }));
    view.read_with(cx, |view, _| assert!(view.prefs.whats_new.is_none()));
}

/// Restarting onto a ready release never cuts work off: while anything is
/// still working — a turn, or background work that outlives its idle
/// Main — the restart waits, asks nothing, ends no Thread, and says what
/// it waits for.
#[gpui::test]
fn a_ready_release_waits_for_what_is_working(cx: &mut TestAppContext) {
    use ferrite_core::progress::{BackgroundTask, ProgressEvent, TaskStatus};
    type Work = fn(&Entity<CockpitView>, ThreadKey, &Fake, &mut gpui::VisualTestContext);
    let working: [(&str, Work); 2] = [
        ("a working turn", |view, thread, fake, cx| {
            let _ = view.update(cx, |view, cx| {
                view.cockpit.update(cx, |cockpit, _| cockpit.send(thread, "Run the checks".into()))
            });
            fake.streams.borrow()[0]
                .send(SessionEvent::TextDelta { text: "Running them.".into() })
                .unwrap();
        }),
        ("background work behind an idle Main", |_, _, fake, _| {
            fake.streams.borrow()[0]
                .send(SessionEvent::Progress {
                    event: ProgressEvent::BackgroundSnapshot {
                        tasks: vec![BackgroundTask {
                            id: "task:1".into(),
                            label: "cargo test --workspace".into(),
                            detail: "local_bash".into(),
                            status: TaskStatus::Working,
                        }],
                    },
                })
                .unwrap();
        }),
    ];
    for (n, (what, work)) in working.into_iter().enumerate() {
        let (core, fake) = cockpit(&format!("update-waits-{n}"), 1);
        let thread = core.threads()[0];
        let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
        work(&view, thread, &fake, cx);
        tick(cx);

        view.update(cx, |view, cx| {
            make_ready(view, "0.5.0");
            view.restart_to_update(cx);
        });
        assert!(!cx.has_pending_prompt(), "{what}: nothing is asked");
        view.read_with(cx, |view, cx| {
            assert_eq!(
                view.ferrite_update.state(),
                &State::Ready { version: "0.5.0".into(), when_idle: true },
                "{what}: it waits for idle"
            );
            assert_eq!(view.in_flight_here(cx).as_deref(), Some("1 agent is working"), "{what}");
            assert_eq!(view.cockpit.read(cx).threads(), vec![thread], "{what}: the Thread stays live");
        });
    }
}

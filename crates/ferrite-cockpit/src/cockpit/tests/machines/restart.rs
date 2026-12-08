//! A machine's Server restarted from Settings › Connections (ADR 0054): its
//! row and its notice say how the restart goes, naming the machine, and a
//! Server that cannot hand its agents over is asked about first. box's
//! Server is played by the test (`box_restarting`), since a Server of this
//! process (`serving`) would restart into this test's own executable.

use super::*;
use ferrite_client::cockpit::ServerRestart;
use ferrite_core::protocol::{self, ClientMessage, ServerMessage, When};
use ferrite_engine::connection::{self as wire, Heard};
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How box's played Server answers a Restart.
#[derive(Clone, Copy)]
enum Answer {
    /// It lets the window go, and the process that replaces it welcomes
    /// the next: on the same boot when it hands over, else on a new one.
    HandsOver,
    /// It says it is restarting and stays, waiting for its agents.
    Waits,
    /// It says the restart did not happen, and why.
    NotRestarted(&'static str),
}

/// box's Server, played where `serving` reaches box for the test `name`.
/// Its welcome names it `instance` and a number for each process; `None`
/// is a Server from before restarts handed the boot on. It serves one
/// Thread, at work; answers every command; and a Restart as `answer` says.
/// Each Restart it is asked goes to the receiver.
fn box_restarting(name: &str, instance: Option<&'static str>, answer: Answer) -> mpsc::Receiver<When> {
    let store = settings_dir(name).join("box");
    std::fs::create_dir_all(&store).unwrap();
    let listener = ferrite_core::link::listen(&ferrite_core::link::address(&store)).unwrap();
    let (told, restarts) = mpsc::channel();
    std::thread::spawn(move || {
        let (heard, hear) = mpsc::channel();
        std::thread::spawn(move || {
            for id in 1.. {
                let Ok(stream) = listener.accept() else {
                    return;
                };
                if wire::Connection::serve(id, stream, heard.clone(), ferrite_core::link::LAGGED_BYTES).is_err() {
                    return;
                }
            }
        });
        let mut connections = BTreeMap::new();
        let mut process = 1;
        for heard in hear {
            match heard {
                Heard::Joined(id, connection) => {
                    connections.insert(id, connection);
                }
                Heard::Gone(id) => {
                    connections.remove(&id);
                }
                Heard::Message(id, ClientMessage::Hello { .. }) => {
                    let boot = match instance {
                        Some(_) => "b-1".to_string(),
                        None => format!("b-{process}"),
                    };
                    let server = protocol::ServerInfo {
                        version: "0.9.0".into(),
                        executable: "/bin/ferrited".into(),
                    };
                    let id_of = ferrite_core::server::ServerId::new("s-1");
                    let mut welcome = protocol::welcome(1, server, boot.clone(), 0, id_of, 0, String::new(), 0);
                    if let ServerMessage::Welcome { instance: named, .. } = &mut welcome {
                        *named = instance.map(|instance| format!("{instance}-{process}"));
                    }
                    let connection = &connections[&id];
                    let _ = connection.send(welcome);
                    let _ = connection.send(ServerMessage::Snapshot(one_at_work(&boot)));
                }
                Heard::Message(id, ClientMessage::Command(command)) => {
                    let Some(connection) = connections.get(&id) else {
                        continue;
                    };
                    let _ = connection.send(ServerMessage::Reply {
                        id: command.id,
                        ok: None,
                        error: None,
                    });
                    let protocol::Op::Restart { when } = command.op else {
                        continue;
                    };
                    let _ = told.send(when);
                    match answer {
                        Answer::NotRestarted(reason) => {
                            let _ = connection.send(ServerMessage::Notification {
                                title: protocol::NOT_RESTARTED.into(),
                                body: Some(reason.into()),
                                sound: protocol::WireSound::None,
                                important: true,
                            });
                        }
                        Answer::Waits => {
                            let _ = connection.send(ServerMessage::Restarting { when });
                        }
                        Answer::HandsOver => {
                            let _ = connection.send(ServerMessage::Restarting { when });
                            process += 1;
                            let connection = connections.remove(&id).unwrap();
                            connection.finish(Instant::now() + Duration::from_secs(5));
                        }
                    }
                }
                _ => {}
            }
        }
    });
    restarts
}

/// A snapshot of box's Server on `boot` with Thread 1 open and at work.
fn one_at_work(boot: &str) -> protocol::Snapshot {
    serde_json::from_value(serde_json::json!({
        "boot_id": boot,
        "revision": 1,
        "threads": [{
            "thread": 1,
            "generation": 1,
            "provider": "claude",
            "first_prompt_sent": true,
            "has_prompt_history": true,
            "starting": false,
            "working": true,
            "tuning": false,
            "native_queue_pending": false,
        }],
        "roster": { "open": [1], "parked": [] },
        "decisions": [],
        "digests": [{ "thread": 1, "digest": { "working": true } }],
    }))
    .unwrap()
}

/// A window on box alone, whose Server the test plays as `instance` and
/// `answer` say, with Settings › Connections open once box is attached.
fn restartable<'a>(
    name: &str,
    instance: Option<&'static str>,
    answer: Answer,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, mpsc::Receiver<When>, &'a mut gpui::VisualTestContext) {
    // Toasts stand still where they land, to be read.
    cx.update(|cx| cx.set_reduce_motion(true));
    let (core, machines) = box_alone(name, serving);
    let restarts = box_restarting(name, instance, answer);
    let (view, cx) = window_of(cx, core, machines, Preferences::ephemeral());
    until(cx, |cx| connection(&view, 0, cx) == Connection::Online && box_attached(&view, cx));
    view.update(cx, |view, cx| view.open_connections(cx));
    tick(cx);
    (view, restarts, cx)
}

fn box_attached(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> bool {
    view.read_with(cx, |view, cx| {
        let machine = view.machines.as_ref().unwrap().held(1).unwrap();
        attached(view.cockpit.read(cx), machine)
    })
}

/// box's row as Settings › Connections builds it: its status, its mark,
/// what it says under them, and whether Restart takes a press.
fn box_row(
    view: &Entity<CockpitView>,
    cx: &mut gpui::VisualTestContext,
) -> (String, Option<Mark>, Option<String>, bool) {
    connection_groups(view, cx)
        .into_iter()
        .flat_map(|group| group.rows)
        .find_map(|row| match row.control {
            settings::Control::ConnectionRow(row) if row.name.as_ref() == "box" => {
                let restart = row
                    .actions
                    .iter()
                    .find(|action| action.id.as_ref() == "connection-restart-1")
                    .expect("box's Restart");
                Some((
                    row.status.to_string(),
                    row.mark,
                    row.detail.map(|detail| detail.to_string()),
                    restart.enabled,
                ))
            }
            _ => None,
        })
        .expect("box's row")
}

/// Press box's Restart, as its menu does.
fn press_restart(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    let restart = connection_act(view, "connection-restart-1", cx);
    cx.update(|window, cx| restart(window, cx));
    tick(cx);
}

/// What the notice drawn last says: its title, then its message.
fn notice(cx: &mut gpui::VisualTestContext) -> Vec<String> {
    settles(cx);
    cx.update(|window, _| window.debug_text("notification-card"))
        .unwrap_or_default()
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn says(cx: &mut gpui::VisualTestContext, title: &str, message: &str) {
    let said = notice(cx);
    assert!(
        said.iter().any(|line| line == title) && said.iter().any(|line| line == message),
        "{title} / {message}: {said:?}"
    );
}

/// box's restart, as the window sees it through.
fn box_restart(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<ServerRestart> {
    view.read_with(cx, |view, cx| {
        let machine = view.machines.as_ref().unwrap().held(1).unwrap();
        view.cockpit.read(cx).server_restart(machine).cloned()
    })
}

/// A press of box's Restart restarts box's Server and the window sees it
/// through: its row reads Restarting… on the working ring and takes no
/// second press, its notice names box, and box's agents keep working. box
/// is never read as gone: no band goes up and it stays connected. Back on
/// the same boot in another process, the row reads Connected again and
/// the notice says box's server restarted.
#[gpui::test]
fn a_machines_restart_reads_on_its_row_and_its_notice(cx: &mut TestAppContext) {
    let (view, restarts, cx) = restartable("restart-row", Some("i"), Answer::HandsOver, cx);
    assert_eq!(box_row(&view, cx), ("Connected".into(), Some(Mark::Dot(theme::OK)), None, true));

    press_restart(&view, cx);
    assert_eq!(restarts.recv_timeout(Duration::from_secs(5)), Ok(When::Now));
    until(cx, |cx| box_restart(&view, cx) == Some(ServerRestart::Restarting));
    assert_eq!(box_row(&view, cx), ("Restarting…".into(), Some(Mark::Working), None, false));
    says(cx, "Restarting box’s server…", "Your agents keep working.");

    // The window tries box again once the restart's grace has passed, on
    // the wall clock: nothing lands meanwhile.
    let deadline = Instant::now() + Duration::from_secs(30);
    let on_box = view.read_with(cx, |view, _| view.machines.as_ref().unwrap().held(1).unwrap());
    while !matches!(box_restart(&view, cx), Some(ServerRestart::Restarted { .. })) {
        assert!(Instant::now() < deadline, "box's restart was never seen through");
        assert_eq!(connection(&view, 0, cx), Connection::Online, "box reads connected throughout");
        let band = view.read_with(cx, |view, _| view.server_bands.detached(on_box));
        assert_eq!(band, None, "no band says box is gone");
        tick(cx);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(box_row(&view, cx), ("Connected".into(), Some(Mark::Dot(theme::OK)), None, true));
    says(cx, "box’s server restarted", "It runs 0.9.0.");
}

/// A Restart pressed again while box's is under way asks nothing more of
/// box: its Server hears one, and the row still reads Restarting….
#[gpui::test]
fn a_second_press_while_a_machine_restarts_asks_nothing_more(cx: &mut TestAppContext) {
    let (view, restarts, cx) = restartable("restart-twice", Some("i"), Answer::Waits, cx);
    press_restart(&view, cx);
    assert_eq!(restarts.recv_timeout(Duration::from_secs(5)), Ok(When::Now));
    until(cx, |cx| box_restart(&view, cx) == Some(ServerRestart::Restarting));

    press_restart(&view, cx);
    assert!(
        restarts.recv_timeout(Duration::from_millis(500)).is_err(),
        "box's Server is asked once"
    );
    assert_eq!(box_restart(&view, cx), Some(ServerRestart::Restarting));
    assert_eq!(box_row(&view, cx), ("Restarting…".into(), Some(Mark::Working), None, false));
}

/// A restart box's Server says did not happen reads failed: the row says
/// why under it and offers Restart again, and the notice says it of box.
#[gpui::test]
fn a_machines_restart_that_did_not_happen_says_why(cx: &mut TestAppContext) {
    // The Server's reason, as its errors read: lowercase. The notice opens
    // a sentence with it.
    let reason = "this server's executable is gone";
    let (view, _restarts, cx) = restartable("restart-refused", Some("i"), Answer::NotRestarted(reason), cx);
    press_restart(&view, cx);
    until(cx, |cx| matches!(box_restart(&view, cx), Some(ServerRestart::Failed { .. })));
    assert_eq!(
        box_row(&view, cx),
        (
            "Connected".into(),
            Some(Mark::Dot(theme::OK)),
            Some(format!("Did not restart: {reason}")),
            true
        )
    );
    says(
        cx,
        "box’s server did not restart",
        "This server's executable is gone. Click to try again.",
    );
}

/// A restart whose successor box never reaches reads failed after 30 s,
/// with why: the row, still connecting to box, says so under it and takes
/// no press while box is away.
#[gpui::test]
fn a_machines_restart_not_back_in_time_says_why(cx: &mut TestAppContext) {
    let clock = ferrite_core::clock::Fixture::install(ferrite_core::clock::now());
    let (view, restarts, cx) = restartable("restart-timeout", Some("i"), Answer::HandsOver, cx);
    press_restart(&view, cx);
    assert_eq!(restarts.recv_timeout(Duration::from_secs(5)), Ok(When::Now));
    box_down(true);
    until(cx, |cx| box_restart(&view, cx) == Some(ServerRestart::Restarting));
    clock.advance(Duration::from_secs(31));
    until(cx, |cx| matches!(box_restart(&view, cx), Some(ServerRestart::Failed { .. })));
    let Some(ServerRestart::Failed { reason }) = box_restart(&view, cx) else {
        unreachable!()
    };
    assert!(reason.starts_with("Not back after 30 s"), "{reason}");
    let (status, _, detail, offered) = box_row(&view, cx);
    assert_eq!(status, "Connecting…");
    assert_eq!(detail, Some(format!("Did not restart: {reason}")));
    assert!(!offered, "box is away: there is nothing to restart");
    says(cx, "box’s server did not restart", &format!("{reason}. Click to try again."));
    box_down(false);
}

/// box's Server from before restarts handed the boot on ends box's agents'
/// turns, so with one at work Restart asks first, naming box, as Stop
/// does. Cancelled, nothing is asked of box; confirmed, box restarts, and
/// its notice says the agents stop for a moment.
#[gpui::test]
fn an_older_machines_restart_asks_first(cx: &mut TestAppContext) {
    let (view, restarts, cx) = restartable("restart-older", None, Answer::Waits, cx);
    until(cx, |cx| view.read_with(cx, |view, cx| view.in_flight(|_| true, cx).is_some()));

    press_restart(&view, cx);
    let (asked, why) = cx.pending_prompt().expect("Restart asks first");
    assert_eq!(asked, "Restart box's server?");
    assert!(why.contains("cuts their turns off"), "{why}");
    cx.simulate_prompt_answer("Cancel");
    tick(cx);
    assert!(restarts.recv_timeout(Duration::from_millis(300)).is_err(), "cancelled");
    assert_eq!(box_restart(&view, cx), None);

    press_restart(&view, cx);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Restart");
    tick(cx);
    assert_eq!(restarts.recv_timeout(Duration::from_secs(5)), Ok(When::Now));
    until(cx, |cx| box_restart(&view, cx) == Some(ServerRestart::Restarting));
    says(cx, "Restarting box’s server…", "Your agents stop for a moment; their Threads resume.");
}

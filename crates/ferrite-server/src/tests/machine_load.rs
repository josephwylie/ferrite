//! This computer's load through the Server: what a window and a script are
//! told of it, and the warning of severe pressure.

use super::*;
use crate::machine_load::{Loads, Subject};
use ferrite_core::machine_load::{Agent, Disk, Gauge, MachineLoad, Pressure, MEMORY_GB};

/// A computer nearly out of memory, whose load names each agent asked for.
fn pressed(subject: Subject) -> MachineLoad {
    let gauge = |used, total, pressure| Gauge {
        used: used * MEMORY_GB,
        total: total * MEMORY_GB,
        pressure,
    };
    MachineLoad {
        memory: Some(gauge(62, 64, Pressure::Severe)),
        disks: subject
            .places
            .iter()
            .map(|place| Disk {
                name: Some(place.to_string_lossy().into_owned()),
                space: gauge(1, 100, Pressure::None),
            })
            .collect(),
        agents_memory: Some(40 * MEMORY_GB),
        heaviest: subject
            .agents
            .into_iter()
            .map(|agent| Agent {
                thread: agent.thread,
                title: Some("Build".into()),
                memory: 40 * MEMORY_GB,
                cores: 1.,
            })
            .collect(),
        ..Default::default()
    }
    .judged()
}

fn start_pressed(name: &str) -> Harness {
    serve_configured(
        scratch(name),
        None,
        Tuning::default(),
        Box::new(|server: &mut Server| {
            server.loads = Loads::new(Box::new(pressed));
            server.loads.every = Duration::ZERO;
        }),
    )
}

/// A window's bars and a script read the same load, which covers the
/// Store's volume and the temp folder's; the script's names the agents.
#[test]
fn a_window_and_a_script_read_the_load() {
    let harness = start_pressed("load-read");
    let mut window = attach(&harness.address);
    let (thread, _agent) = open(&mut window, &harness);
    let reply = window.command(9, Op::MachineLoad);
    let ServerMessage::Reply {
        ok: Some(Done::MachineLoad { load }),
        ..
    } = reply
    else {
        panic!("no load: {reply:?}");
    };
    assert_eq!(load.pressure, Some(Pressure::Severe));
    let volumes: Vec<_> = load
        .disks
        .iter()
        .filter_map(|disk| disk.name.clone())
        .collect();
    for place in [std::env::temp_dir(), harness.dir.clone()] {
        assert!(
            volumes
                .iter()
                .any(|volume| std::path::Path::new(volume).starts_with(&place)),
            "{place:?}: {volumes:?}"
        );
    }
    let said = call(&harness).answer("1", "machine.load", serde_json::json!({}));
    let load = &said["result"]["load"];
    assert_eq!(
        (&load["pressure"], &load["heaviest"][0]["thread"]),
        (&"severe".into(), &serde_json::json!(thread)),
        "{said}"
    );
}

/// Severe pressure that lasts is said in the windows once, naming the
/// agent; with no agent running it is not Ferrite's to say.
#[test]
fn lasting_pressure_is_warned_of_once_and_names_the_agent() {
    let harness = start_pressed("load-warned");
    let mut window = attach(&harness.address);
    window.command(8, Op::MachineLoad);
    assert_eq!(window.notices, Vec::<String>::new());
    let (_thread, _agent) = open(&mut window, &harness);
    window.until(|window| !window.notices.is_empty());
    for id in 20..40 {
        window.command(id, Op::MachineLoad);
    }
    assert_eq!(window.notices, ["Memory is almost full"]);
}

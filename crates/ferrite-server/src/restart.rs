//! `ferrited restart [--when idle|now]`: ask this machine's Server to
//! restart, as a window's Restart asks it (ADR 0054), and wait until the
//! Server that replaces it answers, judged as the window judges it
//! (`ferrite_core::server::restart`). It never starts a Server.

use std::io;
use std::path::Path;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use ferrite_core::link::{self, Client};
use ferrite_core::protocol::{self, ClientMessage, Command, Op, Peer, ServerMessage, When};
use ferrite_core::server::restart::{self, Back, Process, MARK_STANDS, STILL_RUNNING, TIMEOUT};

/// When a restart happens unless `--when` says otherwise.
const DEFAULT_WHEN: When = When::Now;

/// How often a Server that does not answer yet is tried again.
const POLL: Duration = Duration::from_millis(25);
/// How long a Server that took the connection has to welcome it.
const WELCOME: Duration = Duration::from_secs(5);
const USAGE: &str = "usage: ferrited restart [--when idle|now]";

/// `ferrited restart …`, `args` after `restart`: the process's exit code.
/// 0 once another Server process answers, 1 when the restart did not
/// happen (said on stderr), 2 for a usage error.
pub fn cli(args: &[String], store: &Path) -> i32 {
    let when = match args {
        [] => DEFAULT_WHEN,
        [flag, when] if flag == "--when" => match when.as_str() {
            "idle" => When::Idle,
            "now" => When::Now,
            _ => return usage(),
        },
        _ => return usage(),
    };
    match restart(store, when) {
        Ok(()) => {
            println!("ferrited: the Ferrite server restarted");
            0
        }
        Err(reason) => {
            eprintln!("ferrited: the Ferrite server did not restart: {reason}");
            1
        }
    }
}

fn usage() -> i32 {
    eprintln!("{USAGE}");
    2
}

/// Ask the Server for the Store in `store` to restart `when`, and see it
/// through: the reason when it did not happen. In another restart's gap,
/// its successor is asked.
fn restart(store: &Path, when: When) -> Result<(), String> {
    let address = link::address(store);
    let (mut client, from) = match attach(&address, WELCOME) {
        Ok(attached) => attached,
        Err(_) if restart::under_way(&link::api_address(store)) => {
            seek(&address, Instant::now() + MARK_STANDS)
                .map_err(|error| format!("no Ferrite server answers after a restart: {error}"))?
        }
        Err(error) => {
            return Err(format!(
                "no Ferrite server answers at {}: {error}",
                address.display()
            ))
        }
    };
    if when == When::Now && !from.hands_over() {
        return Err("this server ends every agent's turn when it restarts; \
             `ferrited restart --when idle` restarts it once they are idle"
            .into());
    }
    if when == When::Idle {
        eprintln!("ferrited: the server restarts once every agent is idle; waiting");
    }
    client
        .send(&ClientMessage::Command(Command {
            id: 1,
            op: Op::Restart { when },
        }))
        .map_err(|error| format!("the restart could not be asked: {error}"))?;
    // The Server owes word of a restart due now within `TIMEOUT`; one that
    // waits for idle may wait as long as the agents work. Once the Server
    // lets go, its successor has `TIMEOUT` to answer.
    let asked = (when == When::Now).then(|| Instant::now() + TIMEOUT);
    let mut back_by = None;
    let mut let_go = false;
    loop {
        hear(&mut client, back_by.or(asked), &mut let_go)?;
        let until = *back_by.get_or_insert_with(|| Instant::now() + TIMEOUT);
        let (attached, reached) = seek(&address, until)
            .map_err(|error| format!("Not back after {} s ({error})", TIMEOUT.as_secs()))?;
        match from.back(&reached, let_go) {
            Back::Restarted => return Ok(()),
            Back::StillRunning => return Err(STILL_RUNNING.into()),
            // The same Server, the restart still asked of it: hear it on.
            Back::NoSign => client = attached,
        }
    }
}

/// Hear the Server until it lets this client go: an error when it says the
/// restart did not happen, or says nothing by `deadline`.
fn hear(client: &mut Client, deadline: Option<Instant>, let_go: &mut bool) -> Result<(), String> {
    loop {
        let message = match deadline {
            Some(deadline) => client
                .messages
                .recv_timeout(deadline.saturating_duration_since(Instant::now())),
            None => client
                .messages
                .recv()
                .map_err(|_| RecvTimeoutError::Disconnected),
        };
        match message {
            Ok(ServerMessage::Reply {
                id: 1,
                error: Some(error),
                ..
            }) => return Err(error.message),
            Ok(ServerMessage::Notification { title, body, .. })
                if title == protocol::NOT_RESTARTED =>
            {
                return Err(body.unwrap_or_else(|| STILL_RUNNING.into()))
            }
            Ok(ServerMessage::Restarting { .. }) => *let_go = true,
            Ok(_) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                return Err(format!(
                    "Still the same server after {} s",
                    TIMEOUT.as_secs()
                ))
            }
        }
    }
}

/// Attach to whichever Server answers at `address` by `until`.
fn seek(address: &Path, until: Instant) -> io::Result<(Client, Process)> {
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match attach(address, left.min(WELCOME)) {
            Err(_) if !left.is_zero() => std::thread::sleep(POLL),
            attached => return attached,
        }
    }
}

/// Attach as a client, and name the Server process that welcomed it.
fn attach(address: &Path, patience: Duration) -> io::Result<(Client, Process)> {
    let hello = ClientMessage::Hello {
        generation: protocol::GENERATION,
        client: Peer {
            name: "ferrited restart".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        },
        capabilities: Vec::new(),
    };
    let attached = Client::attach_within(address, hello, patience)?;
    let process = Process::welcomed(&attached.welcome)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no welcome"))?;
    Ok((attached.client, process))
}

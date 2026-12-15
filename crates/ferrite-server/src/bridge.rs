//! `ferrited bridge` (ADR 0026): what a window's `ssh` runs on a machine.
//! It makes sure the machine's Server runs, then carries stdin to the
//! Server's socket and the socket to stdout until either ends — one
//! window's connection, spoken over ssh's stdio. `ferrited api-bridge` is
//! the CLI's (ADR 0027): the same, to the Server's API, and like the
//! CLI it never starts a Server. `ferrited endpoint-bridge NAME` carries
//! one connection of a Session on another computer to the self-hosted
//! server NAME this machine is home to (ADR 0057), which its Server says
//! where it listens.

use std::io;
use std::net::TcpStream;
use std::path::Path;

use ferrite_core::endpoint::Address;
use ferrite_core::link::{self, TryClone};

/// Bridge a window until it or the Server goes.
pub fn run(store: &Path, executable: &Path) -> i32 {
    carry(
        ferrite_core::server::agent::ensure_running(store, executable)
            .and_then(|()| link::connect(&link::address(store))),
    )
}

/// Bridge one CLI call to the API, or say there is no Server to answer it.
pub fn api(store: &Path) -> i32 {
    let address = ferrite_core::link::api_address(store);
    carry(link::connect(&address).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("no Ferrite server at {}: {error}", address.display()),
        )
    }))
}

/// Carry one connection to the self-hosted server `name`, or say why not.
/// It ends when either side does.
pub fn endpoint(store: &Path, name: Option<&str>) -> i32 {
    let connected = name
        .ok_or_else(|| io::Error::other("name the self-hosted server: ferrited endpoint-bridge NAME"))
        .and_then(|name| carried_target(&link::api_address(store), name))
        .and_then(TcpStream::connect);
    let carried = connected.and_then(|mut stream| {
        let mut upload = stream.try_clone()?;
        std::thread::Builder::new()
            .name("ferrited-endpoint-up".into())
            .spawn(move || {
                let mut input = io::stdin();
                let mut read = [0; 16 * 1024];
                loop {
                    match io::Read::read(&mut input, &mut read) {
                        // The Session closed its connection: this one ends
                        // with it, though the server is silent. Only the
                        // process ending is sure to wake the read below on
                        // every system.
                        Ok(0) | Err(_) => std::process::exit(0),
                        // The server took no more: what it answered first
                        // is still carried back, to its end.
                        Ok(count) if io::Write::write_all(&mut upload, &read[..count]).is_err() => return,
                        Ok(_) => {}
                    }
                }
            })?;
        link::relay(&mut stream, &mut io::stdout())
    });
    match carried {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("ferrited: {error}");
            1
        }
    }
}

/// Where the self-hosted server `name` listens, as the Server whose API is
/// at `api` says: its host and port, or its refusal in words.
pub(crate) fn carried_target(api: &Path, name: &str) -> io::Result<String> {
    let mut stream = link::connect(api)
        .map_err(|error| io::Error::new(error.kind(), format!("no Ferrite server at {}: {error}", api.display())))?;
    let request = serde_json::json!({ "id": "1", "method": "endpoint.address", "params": { "endpoint": name } });
    link::send(&mut stream, &request)?;
    let answer: serde_json::Value = link::Lines::new(stream)
        .next_message()?
        .ok_or_else(|| io::Error::other("the Ferrite server did not answer"))?;
    if let Some(refusal) = answer["error"]["message"].as_str() {
        return Err(io::Error::other(refusal.to_owned()));
    }
    let address = answer["result"]["address"]
        .as_str()
        .ok_or_else(|| io::Error::other(format!("the Ferrite server answered no address: {answer}")))?;
    Ok(Address::parse(address).map_err(io::Error::other)?.target())
}

/// Carry stdio over `connected`. What fails is said on stderr, which ssh
/// hands back to the caller.
fn carry(connected: io::Result<link::Stream>) -> i32 {
    let bridged = connected.and_then(|mut stream| {
        let mut upload = stream.try_clone()?;
        std::thread::Builder::new()
            .name("ferrited-bridge-up".into())
            .spawn(move || {
                let _ = io::copy(&mut io::stdin(), &mut upload);
                // The caller went: so does the download below.
                let _ = upload.shutdown();
            })?;
        link::relay(&mut stream, &mut io::stdout())
    });
    match bridged {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("ferrited: {error}");
            1
        }
    }
}

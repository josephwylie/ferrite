//! `ferrited endpoint-bridge NAME`, the binary itself (ADR 0057): one
//! connection of a Session on another computer, carried over its stdio as
//! `ssh` would run it, to the self-hosted server NAME the machine's
//! running `ferrited server` is home to, which that Server says where it
//! listens.

#[path = "../../ferrite-core/src/test_temp.rs"]
mod test_temp;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const HOME: &str = "0123456789abcdef0123456789abcdef";

fn ferrited(store: &Path, words: &[&str]) -> Command {
    let mut command = Command::new(std::env::var_os("CARGO_BIN_EXE_ferrited").unwrap());
    command
        .args(words)
        .env("FERRITE_STORE", store)
        // A terminal's launch: the login shell is not asked.
        .env("TERM", "dumb");
    command
}

/// A server that sends back what it is sent, a little at a time.
fn echo() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reading = stream.try_clone().unwrap();
                let mut writing = stream;
                let mut buffer = [0; 4096];
                while let Ok(read @ 1..) = reading.read(&mut buffer) {
                    std::thread::sleep(Duration::from_micros(200));
                    if writing.write_all(&buffer[..read]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    address
}

/// A server that reads a request and then neither reads, writes nor
/// closes, as one deep in a long prompt's prefill: its end of each
/// connection comes on the channel.
fn thinking() -> (SocketAddr, std::sync::mpsc::Receiver<std::net::TcpStream>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (held, holding) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 4096]);
            let _ = held.send(stream);
        }
    });
    (address, holding)
}

/// The Endpoint `id` at `address`, homed at `home`, as an accounts file
/// keeps it.
fn kept(id: &str, address: &str, home: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id, "address": address, "models": ["qwen4"],
        "made_ms": 1, "changed_ms": 1, "home": home,
    })
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Bytes go both ways, a large body whole past a slow reader; a Session
/// that closes its connection ends it, though the server is silent, and
/// the server's with it; a name the machine is not home to, and one at a
/// network address, are refused in words, nothing carried.
#[test]
fn the_endpoint_bridge_carries_a_connection_to_the_server_it_is_home_to() {
    let root = std::env::temp_dir().join(format!("ferrite-endpoint-bridge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = root.join("threads");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join("server-id"), HOME).unwrap();
    std::fs::create_dir_all(root.join("accounts")).unwrap();
    let (quiet, held) = thinking();
    let records = serde_json::json!({
        "endpoints": [
            kept("gpu", &format!("http://{}", echo()), HOME),
            kept("quiet", &format!("http://{quiet}"), HOME),
            kept("studio", "http://127.0.0.1:9", "fedcba9876543210fedcba9876543210"),
            kept("lan", "http://192.0.2.7:8080", HOME),
        ],
    });
    std::fs::write(root.join("accounts").join("accounts.json"), records.to_string()).unwrap();
    let _server = Running(ferrited(&store, &["server"]).spawn().expect("ferrited starts"));
    let deadline = Instant::now() + Duration::from_secs(20);
    while ferrite_core::link::connect(&ferrite_core::link::api_address(&store)).is_err() {
        assert!(Instant::now() < deadline, "the API never listened");
        std::thread::sleep(Duration::from_millis(50));
    }

    let mut bridge = ferrited(&store, &["endpoint-bridge", "gpu"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut to, mut from) = (bridge.stdin.take().unwrap(), bridge.stdout.take().unwrap());
    let body: Vec<u8> = (0..4u32 << 20).map(|at| at as u8).collect();
    let sent = body.clone();
    let writer = std::thread::spawn(move || {
        to.write_all(&sent).unwrap();
        to
    });
    let mut back = vec![0; body.len()];
    from.read_exact(&mut back).unwrap();
    assert!(back == body, "the body came back whole");
    drop(writer.join().unwrap());
    assert!(bridge.wait().unwrap().success(), "it ends once the Session's side is done and the server's answer is in");

    let mut silent = ferrited(&store, &["endpoint-bridge", "quiet"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    silent.stdin.as_mut().unwrap().write_all(b"POST /v1/messages").unwrap();
    let mut server = held.recv_timeout(Duration::from_secs(10)).expect("the server has the request");
    drop(silent.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(5);
    while silent.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the Session's end ends the bridge, though the server is silent");
        std::thread::sleep(Duration::from_millis(20));
    }
    while server.write_all(b"late").is_ok() {
        assert!(Instant::now() < deadline, "the server's connection ends with it");
        std::thread::sleep(Duration::from_millis(20));
    }

    for (name, words) in [
        ("studio", "studio is no self-hosted server"),
        ("lan", "a network address"),
    ] {
        let refused = ferrited(&store, &["endpoint-bridge", name]).stdin(Stdio::null()).output().unwrap();
        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success() && said.contains(words), "{name}: {said}");
        assert!(refused.stdout.is_empty(), "{name}: nothing carried");
    }
    let _ = std::fs::remove_dir_all(&root);
}

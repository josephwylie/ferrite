//! Connections carried to a self-hosted server another computer is home to
//! (ADR 0057), for a Session here whose server listens on its home's
//! loopback: a listener on this computer's loopback, whose each connection
//! is one Tunnel to the server through the home's saved transport, copied
//! both ways as raw bytes.

use std::io;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ferrite_core::link;
use ferrite_core::machine::{Dial, Tunnel};

use super::spawn;

/// How often the listener looks for a connection, or for its end.
const ACCEPT: Duration = Duration::from_millis(50);

/// A listener whose connections are carried, closed when dropped.
pub(crate) struct Carried {
    port: u16,
    closed: Arc<AtomicBool>,
}

impl Carried {
    /// Listen on `127.0.0.1` at a port of the system's choosing, each
    /// connection carried through a Tunnel `dial` opens.
    pub(crate) fn open(dial: Dial) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let closed = Arc::new(AtomicBool::new(false));
        let open = Arc::clone(&closed);
        let dial = Arc::new(dial);
        spawn("ferrite-endpoint-listen", move || {
            while !open.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let dial = Arc::clone(&dial);
                        spawn("ferrite-endpoint-carry", move || carry(stream, dial()));
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(ACCEPT),
                    Err(error) => {
                        ferrite_core::log!("server: a carried connection was not accepted: {error}");
                        std::thread::sleep(ACCEPT);
                    }
                }
            }
        });
        Ok(Self { port, closed })
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for Carried {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

/// Copy `stream` and the Tunnel both ways until either ends.
fn carry(stream: TcpStream, tunnel: io::Result<Tunnel>) {
    let Tunnel { mut from, to, ended } = match tunnel {
        Ok(tunnel) => tunnel,
        Err(error) => {
            ferrite_core::log!("server: a connection could not be carried: {error}");
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };
    let blocking = stream.set_nonblocking(false);
    let Ok(mut upload) = blocking.and_then(|()| stream.try_clone()) else {
        return;
    };
    spawn("ferrite-endpoint-up", move || {
        let mut to = to;
        let _ = link::relay(&mut upload, &mut to);
        // Dropping the Tunnel's input tells the home this side is done.
        drop(to);
    });
    let mut download = stream;
    let _ = link::relay(&mut from, &mut download);
    let _ = download.shutdown(Shutdown::Both);
    if let Some(failure) = ended() {
        ferrite_core::log!("server: a carried connection ended: {failure:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// A server on this computer's loopback that sends back what it is
    /// sent, read `slowly` when asked.
    fn echo(slowly: bool) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut reading = stream.try_clone().unwrap();
                    let mut writing = stream;
                    let mut buffer = [0; 4096];
                    while let Ok(read @ 1..) = reading.read(&mut buffer) {
                        if slowly {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        if writing.write_all(&buffer[..read]).is_err() {
                            break;
                        }
                    }
                });
            }
        });
        address
    }

    /// A Dial whose Tunnel is a plain connection to `address`.
    fn straight(address: std::net::SocketAddr) -> Dial {
        Box::new(move || {
            let stream = TcpStream::connect(address)?;
            Ok(Tunnel {
                from: Box::new(stream.try_clone()?),
                to: Box::new(stream),
                ended: Box::new(|| None),
            })
        })
    }

    /// Each connection to the listener reaches the server through its own
    /// Tunnel, bytes both ways, a large body whole past a slow reader.
    #[test]
    fn each_connection_is_carried_through_a_tunnel_of_its_own() {
        let carried = Carried::open(straight(echo(true))).unwrap();
        let body: Vec<u8> = (0..4 << 20).map(|at: u32| at as u8).collect();
        let mut connections: Vec<TcpStream> = (0..2)
            .map(|_| TcpStream::connect(("127.0.0.1", carried.port())).unwrap())
            .collect();
        let mut sending = connections[0].try_clone().unwrap();
        let sent = body.clone();
        let writer = std::thread::spawn(move || sending.write_all(&sent).unwrap());
        let mut back = vec![0; body.len()];
        connections[0].read_exact(&mut back).unwrap();
        writer.join().unwrap();
        assert!(back == body, "the body came back whole");

        connections[1].write_all(b"ping").unwrap();
        let mut pong = [0; 4];
        connections[1].read_exact(&mut pong).unwrap();
        assert_eq!(&pong, b"ping");
    }
}

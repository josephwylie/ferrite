//! Connections carried to a self-hosted server another computer is home to
//! (ADR 0057), for a Session here whose server listens on its home's
//! loopback: a listener on this computer's loopback, whose each connection
//! is one Tunnel to the server through the home's saved transport, copied
//! both ways as raw bytes. Closing the listener closes every connection it
//! carries.

use std::collections::BTreeMap;
use std::io;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ferrite_core::link;
use ferrite_core::machine::{Dial, Tunnel};

use super::spawn;

/// How often the listener looks for a connection, or for its end.
const ACCEPT: Duration = Duration::from_millis(50);
/// How many connections one listener carries at once: each is two threads
/// here and a process or a stream at the home. More wait to be accepted.
pub(super) const AT_ONCE: usize = 16;

/// A listener whose connections are carried, closed with each of them
/// when dropped.
pub(crate) struct Carried {
    port: u16,
    open: Arc<Open>,
}

/// The connections a listener carries now, by an id of each.
#[derive(Default)]
struct Open {
    /// `None` once the listener closed.
    streams: Mutex<Option<BTreeMap<u64, TcpStream>>>,
    next: AtomicU64,
}

impl Open {
    fn streams(&self) -> MutexGuard<'_, Option<BTreeMap<u64, TcpStream>>> {
        self.streams.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many it carries, or none once it closed.
    fn carrying(&self) -> Option<usize> {
        self.streams().as_ref().map(BTreeMap::len)
    }

    /// Count `stream` as carried, so closing ends it: its id, or none once
    /// the listener closed.
    fn keep(&self, stream: &TcpStream) -> Option<u64> {
        let kept = stream.try_clone().ok()?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.streams().as_mut()?.insert(id, kept);
        Some(id)
    }

    fn forget(&self, id: u64) {
        if let Some(streams) = self.streams().as_mut() {
            streams.remove(&id);
        }
    }

    fn close(&self) {
        for stream in self.streams().take().into_iter().flat_map(BTreeMap::into_values) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

impl Carried {
    /// Listen on `127.0.0.1` at a port of the system's choosing, each
    /// connection carried through a Tunnel `dial` opens.
    pub(crate) fn open(dial: Dial) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let open = Arc::new(Open {
            streams: Mutex::new(Some(BTreeMap::new())),
            ..Open::default()
        });
        let listening = Arc::clone(&open);
        let dial = Arc::new(dial);
        let started = spawn("ferrite-endpoint-listen", move || {
            while let Some(carrying) = listening.carrying() {
                if carrying >= AT_ONCE {
                    std::thread::sleep(ACCEPT);
                    continue;
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        let Some(id) = listening.keep(&stream) else {
                            let _ = stream.shutdown(Shutdown::Both);
                            continue;
                        };
                        let (open, dial) = (Arc::clone(&listening), Arc::clone(&dial));
                        let carrying = spawn("ferrite-endpoint-carry", move || {
                            carry(stream, dial());
                            open.forget(id);
                        });
                        if !carrying {
                            listening.forget(id);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(ACCEPT),
                    Err(error) => {
                        ferrite_core::log!("server: a carried connection was not accepted: {error}");
                        std::thread::sleep(ACCEPT);
                    }
                }
            }
        });
        if !started {
            return Err(io::Error::other("its listener could not start"));
        }
        Ok(Self { port, open })
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for Carried {
    fn drop(&mut self) {
        self.open.close();
    }
}

/// Copy `stream` and the Tunnel both ways until either ends, then end the
/// Tunnel.
fn carry(stream: TcpStream, tunnel: io::Result<Tunnel>) {
    let Tunnel { mut from, to, ended } = match tunnel {
        Ok(tunnel) => tunnel,
        Err(error) => {
            ferrite_core::log!("server: a connection could not be carried: {error}");
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };
    match stream.set_nonblocking(false).and_then(|()| stream.try_clone()) {
        Ok(mut upload) => {
            // Dropping the Tunnel's input, as this thread ends, tells the
            // home this side is done sending.
            let uploading = spawn("ferrite-endpoint-up", move || {
                let mut to = to;
                let _ = link::relay(&mut upload, &mut to);
            });
            if uploading {
                let _ = link::relay(&mut from, &mut &stream);
            }
        }
        Err(error) => {
            ferrite_core::log!("server: a connection could not be carried: {error}");
            drop(to);
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
    // Its reader goes before `ended`, which waits for a Tunnel that may
    // still be writing into it.
    drop(from);
    if let Some(failure) = ended() {
        ferrite_core::log!("server: a carried connection ended: {failure:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::mpsc;
    use std::time::Instant;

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

    /// A Dial whose Tunnel is a plain connection to `address`, its input
    /// shut when dropped, as a real Tunnel's is.
    fn straight(address: std::net::SocketAddr) -> Dial {
        struct Upload(TcpStream);
        impl Write for Upload {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.write(bytes)
            }
            fn flush(&mut self) -> io::Result<()> {
                self.0.flush()
            }
        }
        impl Drop for Upload {
            fn drop(&mut self) {
                let _ = self.0.shutdown(Shutdown::Write);
            }
        }
        Box::new(move || {
            let stream = TcpStream::connect(address)?;
            Ok(Tunnel {
                from: Box::new(stream.try_clone()?),
                to: Box::new(Upload(stream)),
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

    /// A Tunnel that writes into a channel of one, as a paired link's does,
    /// and whose end waits for its writer: it ends only once nothing
    /// reads it. Its end is told on `ended`.
    fn bounded(ended: mpsc::Sender<()>) -> Dial {
        Box::new(move || {
            let (sending, receiving) = mpsc::sync_channel::<Vec<u8>>(1);
            let writer = std::thread::spawn(move || while sending.send(vec![b'x'; 4096]).is_ok() {});
            struct Reader(mpsc::Receiver<Vec<u8>>, io::Cursor<Vec<u8>>);
            impl Read for Reader {
                fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                    loop {
                        match self.1.read(bytes)? {
                            0 => match self.0.recv() {
                                Ok(next) => self.1 = io::Cursor::new(next),
                                Err(_) => return Ok(0),
                            },
                            read => return Ok(read),
                        }
                    }
                }
            }
            let ended = ended.clone();
            Ok(Tunnel {
                from: Box::new(Reader(receiving, io::Cursor::new(Vec::new()))),
                to: Box::new(io::sink()),
                ended: Box::new(move || {
                    let _ = writer.join();
                    let _ = ended.send(());
                    None
                }),
            })
        })
    }

    /// A client gone mid-stream ends its Tunnel, one still writing
    /// included; dropping the listener closes a connection it carries.
    #[test]
    fn a_connection_ends_whichever_side_ends_first() {
        let (ended, end) = mpsc::channel();
        let carried = Carried::open(bounded(ended)).unwrap();
        let mut gone = TcpStream::connect(("127.0.0.1", carried.port())).unwrap();
        let mut some = [0; 4096];
        gone.read_exact(&mut some).unwrap();
        drop(gone);
        end.recv_timeout(Duration::from_secs(5)).expect("the Tunnel ends with its client");

        let (ended, end) = mpsc::channel();
        let carried = Carried::open(bounded(ended)).unwrap();
        let mut kept = TcpStream::connect(("127.0.0.1", carried.port())).unwrap();
        kept.read_exact(&mut some).unwrap();
        drop(carried);
        end.recv_timeout(Duration::from_secs(5)).expect("the Tunnel ends with its listener");
        let deadline = Instant::now() + Duration::from_secs(5);
        let closed = loop {
            match kept.read(&mut some) {
                Ok(0) | Err(_) => break true,
                Ok(_) if Instant::now() < deadline => {}
                Ok(_) => break false,
            }
        };
        assert!(closed, "the connection is closed with its listener");
    }

    /// One listener carries at most `AT_ONCE` connections; the next is
    /// carried once one ends.
    #[test]
    fn a_listener_carries_so_many_at_once() {
        let carried = Carried::open(straight(echo(false))).unwrap();
        let mut open: Vec<TcpStream> = (0..AT_ONCE)
            .map(|_| {
                let mut stream = TcpStream::connect(("127.0.0.1", carried.port())).unwrap();
                stream.write_all(b"ping").unwrap();
                stream.read_exact(&mut [0; 4]).unwrap();
                stream
            })
            .collect();
        let mut next = TcpStream::connect(("127.0.0.1", carried.port())).unwrap();
        next.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        next.write_all(b"ping").unwrap();
        assert!(next.read_exact(&mut [0; 4]).is_err(), "not carried while so many are");
        drop(open.pop());
        next.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut pong = [0; 4];
        next.read_exact(&mut pong).unwrap();
        assert_eq!(&pong, b"ping");
    }
}

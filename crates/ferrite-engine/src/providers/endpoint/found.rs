//! The model servers listening on this computer (ADR 0058), found only
//! when the operator asks: each TCP port it listens on at loopback or at
//! every address is asked at once, with no key, what it serves. One that
//! lists models is found; one that wants a key is found only when its
//! kind tells itself with none; anything else is no model server. Only
//! keyless `GET`s are sent, and only to this computer's loopback.

use std::collections::BTreeSet;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ferrite_core::endpoint::{Address, Found};

use super::{alike, get, kinds, listed, read_json, Limits};

/// How long a port has to take the connection, and to answer each ask:
/// a server on this computer answers at once.
const ASKED: Limits = Limits {
    reach: Duration::from_millis(300),
    whole: Duration::from_secs(1),
};

/// How long a find has in all: a port still asked then is no server
/// found.
const WITHIN: Duration = Duration::from_secs(3);

/// How many ports one find asks at most, the lowest first: each is asked
/// on a thread of its own.
const MOST: usize = 256;

/// The model servers listening on this computer, by port.
pub fn find() -> Vec<Found> {
    match listening() {
        Ok(listening) => found(asked_at(&listening), WITHIN),
        Err(error) => {
            ferrite_core::log!("endpoint: the ports this computer listens on could not be read: {error}");
            Vec::new()
        }
    }
}

/// Where each port `listening` names is asked, by port: this computer's
/// IPv4 loopback for one listening there or at every address, else its
/// IPv6 loopback; the lowest `MOST` alone. A port listening only at
/// another address is never asked.
fn asked_at(listening: &[SocketAddr]) -> Vec<Address> {
    let here = |ip: &IpAddr| ip.is_loopback() || ip.is_unspecified();
    let ports = |v4: bool| -> BTreeSet<u16> {
        listening
            .iter()
            .filter(|listener| here(&listener.ip()) && listener.is_ipv4() == v4)
            .map(SocketAddr::port)
            .collect()
    };
    let (v4, v6) = (ports(true), ports(false));
    let mut asked: Vec<SocketAddr> = v4.iter().map(|port| SocketAddr::new(Ipv4Addr::LOCALHOST.into(), *port)).collect();
    asked.extend(v6.difference(&v4).map(|port| SocketAddr::new(Ipv6Addr::LOCALHOST.into(), *port)));
    asked.sort_by_key(SocketAddr::port);
    asked
        .into_iter()
        .take(MOST)
        .filter_map(|at| Address::parse(&format!("http://{at}")).ok())
        .collect()
}

/// The model servers at `addresses`, asked all at once and heard until
/// `within` passes, in the order given.
fn found(addresses: Vec<Address>, within: Duration) -> Vec<Found> {
    let deadline = Instant::now() + within;
    let (told, heard) = mpsc::channel();
    for (at, address) in addresses.into_iter().enumerate() {
        let told = told.clone();
        let asked = std::thread::Builder::new()
            .name("ferrite-endpoint-find".into())
            .spawn(move || drop(told.send((at, found_at(&address)))));
        if let Err(error) = asked {
            ferrite_core::log!("endpoint: a port could not be asked: {error}");
        }
    }
    drop(told);
    let mut found = Vec::new();
    // Every port answered once the channel is closed; a late one is let go.
    while let Ok((at, answer)) = heard.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        found.extend(answer.map(|answer| (at, answer)));
    }
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, found)| found).collect()
}

/// What answers at `address`, when it is a model server.
fn found_at(address: &Address) -> Option<Found> {
    let mut response = get(address, "/v1/models", None, ASKED).ok()?;
    let status = response.status().as_u16();
    let (models, keyed) = match status {
        401 | 403 => (Vec::new(), true),
        _ if response.status().is_success() => (listed(&read_json(&mut response)?)?, false),
        _ => return None,
    };
    let kind = kinds::tell(address, ASKED);
    if keyed && kind.is_none() {
        return None;
    }
    let (context, slots) = kinds::read(kind, address, None, ASKED);
    Some(Found {
        address: address.clone(),
        kind,
        context: alike(&models).or(context),
        models: models.into_iter().map(|model| model.id).collect(),
        slots,
        keyed,
        unloads: kind.is_some_and(|kind| kinds::unloads(kind, address, None, ASKED)),
    })
}

/// Each address and port a TCP socket on this computer listens on.
#[cfg(windows)]
fn listening() -> io::Result<Vec<SocketAddr>> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{MIB_TCP6TABLE_OWNER_PID, MIB_TCPTABLE_OWNER_PID};
    // `AF_INET` and `AF_INET6`, as `GetExtendedTcpTable` takes them.
    const V4: u32 = 2;
    const V6: u32 = 23;
    let port = |port: u32| u16::from_be(port as u16);
    let mut listening = Vec::new();
    let v4 = tcp_table(V4)?;
    // SAFETY: `tcp_table` filled the buffer with an `MIB_TCPTABLE_OWNER_PID`
    // whose rows it holds whole, and a `Vec<u32>` is aligned for it.
    for row in unsafe { rows::<MIB_TCPTABLE_OWNER_PID, _>(&v4, |table| table.table.as_ptr()) } {
        listening.push(SocketAddr::new(Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes()).into(), port(row.dwLocalPort)));
    }
    // A computer with IPv6 off has no table of it: its IPv4 ports stand.
    let v6 = tcp_table(V6).unwrap_or_else(|error| {
        ferrite_core::log!("endpoint: the IPv6 ports this computer listens on could not be read: {error}");
        Vec::new()
    });
    // SAFETY: as above, for an `MIB_TCP6TABLE_OWNER_PID`.
    for row in unsafe { rows::<MIB_TCP6TABLE_OWNER_PID, _>(&v6, |table| table.table.as_ptr()) } {
        listening.push(SocketAddr::new(Ipv6Addr::from(row.ucLocalAddr).into(), port(row.dwLocalPort)));
    }
    Ok(listening)
}

/// The TCP table of `family`'s listeners, as `GetExtendedTcpTable` fills
/// it: a count, then that many rows.
#[cfg(windows)]
fn tcp_table(family: u32) -> io::Result<Vec<u32>> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, TCP_TABLE_OWNER_PID_LISTENER};
    let mut table: Vec<u32> = Vec::new();
    let mut size = 0u32;
    loop {
        let into = match table.is_empty() {
            true => std::ptr::null_mut(),
            false => table.as_mut_ptr().cast(),
        };
        // SAFETY: `into` is null with `size` 0, or holds `size` bytes.
        let status = unsafe { GetExtendedTcpTable(into, &mut size, 0, family, TCP_TABLE_OWNER_PID_LISTENER, 0) };
        match status {
            NO_ERROR => return Ok(table),
            // It grew since it was sized: size it again.
            ERROR_INSUFFICIENT_BUFFER => table = vec![0; (size as usize).div_ceil(4) + 1],
            error => return Err(io::Error::from_raw_os_error(error as i32)),
        }
    }
}

/// The rows of the table `T` held in `table`, which starts with their
/// count, as far as `table` holds them whole. With no row it may hold
/// the count alone, shorter than a `T`: none is read then.
///
/// # Safety
/// `table` holds a `T` as `GetExtendedTcpTable` writes one, and `first`
/// gives where its rows start.
#[cfg(windows)]
unsafe fn rows<T, R: Copy>(table: &[u32], first: impl Fn(&T) -> *const R) -> Vec<R> {
    let count = table.first().copied().unwrap_or(0);
    if count == 0 || size_of_val(table) < size_of::<T>() {
        return Vec::new();
    }
    let header = table.as_ptr().cast::<T>();
    // SAFETY: the caller's.
    let start = first(unsafe { &*header });
    let room = (table.len() * 4).saturating_sub(start as usize - header as usize) / size_of::<R>();
    // SAFETY: `start` is within `table`, and `room` rows fit after it.
    unsafe { std::slice::from_raw_parts(start, (count as usize).min(room)) }.to_vec()
}

/// Each address and port a TCP socket on this computer listens on, from
/// the kernel's tables.
#[cfg(target_os = "linux")]
fn listening() -> io::Result<Vec<SocketAddr>> {
    let mut listening = Vec::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        match std::fs::read_to_string(table) {
            Ok(table) => listening.extend(table.lines().skip(1).filter_map(proc_listener)),
            // A computer without IPv6 has no `tcp6`.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(listening)
}

/// The listener a line of `/proc/net/tcp` or `tcp6` is, if it is one:
/// `sl local_address rem_address st …`, the address hex in the kernel's
/// byte order, a word at a time, the state `0A` for listening.
#[cfg(any(target_os = "linux", test))]
fn proc_listener(line: &str) -> Option<SocketAddr> {
    let mut fields = line.split_whitespace();
    let local = fields.nth(1)?;
    if fields.nth(1)? != "0A" {
        return None;
    }
    let (ip, port) = local.split_once(':')?;
    let word = |at: usize| ip.get(at..at + 8).and_then(|word| u32::from_str_radix(word, 16).ok()).map(u32::to_ne_bytes);
    let ip: IpAddr = match ip.len() {
        8 => Ipv4Addr::from(word(0)?).into(),
        32 => {
            let mut bytes = [0; 16];
            for at in 0..4 {
                bytes[at * 4..at * 4 + 4].copy_from_slice(&word(at * 8)?);
            }
            Ipv6Addr::from(bytes).into()
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?))
}

/// Each address and port a TCP socket on this computer listens on, as
/// its `lsof` lists them. Not `netstat`: run by a program that is not
/// Apple's own it ends well and prints nothing (measured, macOS 27).
#[cfg(target_os = "macos")]
fn listening() -> io::Result<Vec<SocketAddr>> {
    use ferrite_core::spawn::NoConsoleWindow as _;
    let mut lsof = std::process::Command::new("/usr/sbin/lsof");
    lsof.args(["-nP", "-iTCP", "-sTCP:LISTEN", "-Ftn"]).no_console_window();
    // It ends with 1 when nothing listens, so only what it printed is read.
    Ok(lsof_listeners(&String::from_utf8_lossy(&lsof.output()?.stdout)))
}

/// The listeners in macOS's `lsof -nP -iTCP -sTCP:LISTEN -Ftn`: for each,
/// a `tIPv4` or `tIPv6` line, then `n127.0.0.1:8080`, `n[::1]:8080` or
/// `n*:8080`, `*` for every address of that family.
#[cfg(any(target_os = "macos", test))]
fn lsof_listeners(listed: &str) -> Vec<SocketAddr> {
    let mut v6 = false;
    listed
        .lines()
        .filter_map(|line| match line.split_at_checked(1)? {
            ("t", family) => {
                v6 = family == "IPv6";
                None
            }
            ("n", name) => {
                let (host, port) = name.rsplit_once(':')?;
                let ip: IpAddr = match host {
                    "*" if v6 => Ipv6Addr::UNSPECIFIED.into(),
                    "*" => Ipv4Addr::UNSPECIFIED.into(),
                    host => host.trim_start_matches('[').trim_end_matches(']').parse().ok()?,
                };
                Some(SocketAddr::new(ip, port.parse().ok()?))
            }
            _ => None,
        })
        .collect()
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn listening() -> io::Result<Vec<SocketAddr>> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "this system's listening ports are not read"))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{closed, headed, routes};
    use super::*;
    use ferrite_core::endpoint::Kind;

    /// A port a test listens on is among those this computer lists, at
    /// the address it listens on. The one test of `listening` on every
    /// system it reads.
    #[test]
    fn a_port_this_computer_listens_on_is_listed() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let listed = listening().unwrap();
        assert!(listed.contains(&at), "{at} is not among {listed:?}");
        let asked = asked_at(&listed);
        assert!(asked.iter().any(|address| address.as_str() == format!("http://{at}")), "{at} is not asked: {asked:?}");
    }

    /// Each port at loopback or every address is asked at loopback, IPv4
    /// first, once, by port; one listening at another address never is.
    #[test]
    fn a_port_is_asked_at_this_computers_loopback_alone() {
        let listening: Vec<SocketAddr> = ["[::]:7000", "0.0.0.0:7000", "127.0.0.1:7001", "[::1]:7002", "192.0.2.7:7003", "[::1]:7001"]
            .map(|at| at.parse().unwrap())
            .into();
        let asked: Vec<String> = asked_at(&listening).iter().map(ToString::to_string).collect();
        assert_eq!(asked, ["http://127.0.0.1:7000", "http://127.0.0.1:7001", "http://[::1]:7002"]);
    }

    /// A computer holding thousands of ports has only the lowest `MOST`
    /// asked.
    #[test]
    fn a_find_asks_the_lowest_ports_alone() {
        let listening: Vec<SocketAddr> = (1000..6000).rev().map(|port| SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port)).collect();
        let asked = asked_at(&listening);
        assert_eq!(asked.len(), MOST);
        assert_eq!(asked.first().map(ToString::to_string).as_deref(), Some("http://127.0.0.1:1000"));
        assert_eq!(asked.last().map(ToString::to_string), Some(format!("http://127.0.0.1:{}", 1000 + MOST - 1)));
    }

    #[test]
    fn a_listening_port_is_read_from_the_kernels_table() {
        let v4 = "   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1 1 0000000000000000 100 0 0 10 0";
        assert_eq!(proc_listener(v4), Some("127.0.0.1:8080".parse().unwrap()));
        let connected = v4.replace(" 0A ", " 01 ");
        assert_eq!(proc_listener(&connected), None, "a connection is no listener");
        let v6 = "   0: 00000000000000000000000001000000:2C6A 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1 1";
        assert_eq!(proc_listener(v6), Some("[::1]:11370".parse().unwrap()));
        assert_eq!(proc_listener("  sl  local_address rem_address   st tx_queue rx_queue"), None, "its head");
    }

    #[test]
    fn a_listening_port_is_read_from_lsof() {
        let listed = "p412\nf7\ntIPv4\nn127.0.0.1:8095\nf8\ntIPv6\nn*:11434\np977\nf5\ntIPv6\nn[::1]:1234\nf6\ntIPv4\nn*:5000\nf9\ntIPv6\nn[fe80::1%lo0]:6000\n";
        let listeners: Vec<String> = lsof_listeners(listed).iter().map(ToString::to_string).collect();
        assert_eq!(listeners, ["127.0.0.1:8095", "[::]:11434", "[::1]:1234", "0.0.0.0:5000"], "one with a zone is at no loopback");
        assert_eq!(lsof_listeners(""), [], "nothing listens");
    }

    /// A port that lists models is found with what its kind reports, one
    /// that wants a key only when its kind tells itself with none, and
    /// nothing else is; none is asked with a key, nor anything but a
    /// `GET`.
    #[test]
    fn a_port_is_found_as_a_model_server_only_when_it_says_so() {
        let (llama, llama_heard) = headed("server: llama.cpp", |path| match path {
            "/v1/models" => (200, r#"{"data":[{"id":"qwen4"}]}"#.into()),
            "/props" => (200, r#"{"total_slots":2,"default_generation_settings":{"n_ctx":65536}}"#.into()),
            "/models" => (200, r#"{"data":[{"id":"qwen4","status":{"value":"loaded"}}]}"#.into()),
            _ => (404, "{}".into()),
        });
        let (polystrata, polystrata_heard) = routes(|path| match path {
            "/health" => (200, r#"{"status":"ok","max_context":32768,"service":"strata"}"#.into()),
            _ => (401, r#"{"error":{"type":"authentication_error"}}"#.into()),
        });
        let (locked, _) = routes(|_| (401, "{}".into()));
        let (web, _) = routes(|_| (404, "<html>".into()));
        let (garbled, _) = routes(|_| (200, "not json".into()));
        let addresses = vec![llama.clone(), locked, polystrata.clone(), web, closed(), garbled];
        let found = found(addresses, WITHIN);
        assert_eq!(
            found,
            [
                Found {
                    address: llama,
                    kind: Some(Kind::LlamaCpp),
                    models: vec!["qwen4".into()],
                    context: Some(65_536),
                    slots: std::num::NonZeroU32::new(2),
                    keyed: false,
                    unloads: true,
                },
                Found {
                    address: polystrata,
                    kind: Some(Kind::PolyStrata),
                    models: vec![],
                    context: Some(32_768),
                    slots: None,
                    keyed: true,
                    unloads: true,
                },
            ]
        );
        for head in llama_heard.try_iter().chain(polystrata_heard.try_iter()) {
            let lower = head.to_ascii_lowercase();
            assert!(head.starts_with("GET "), "{head}");
            assert!(!lower.contains("authorization:") && !lower.contains("x-api-key:"), "{head}");
        }
    }

    /// A port that takes the connection and never answers is let go when
    /// the find's time is up: the rest are found all the same.
    #[test]
    fn a_silent_port_holds_the_find_no_longer_than_its_time() {
        let (models, _) = routes(|_| (200, r#"{"data":[{"id":"qwen4"}]}"#.into()));
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let held = Address::parse(&format!("http://{}", silent.local_addr().unwrap())).unwrap();
        let began = Instant::now();
        let found = found(vec![held, models.clone()], Duration::from_millis(1500));
        assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
        assert_eq!(found.iter().map(|found| &found.address).collect::<Vec<_>>(), [&models]);
        drop(silent);
    }
}

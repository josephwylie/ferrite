//! The TCP sockets listening on this computer, as its kernel or its
//! `lsof` tells them: what finds a model server (`endpoint::found`) and a
//! Thread's local servers (`local_servers`).

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

/// One listening socket, and what leads to its process: its pid, or on
/// Linux the inode one of the process's descriptors names.
#[derive(Clone, Debug)]
pub(crate) struct Listener {
    pub(crate) at: SocketAddr,
    #[cfg(target_os = "linux")]
    pub(crate) inode: u64,
    #[cfg(not(target_os = "linux"))]
    pub(crate) pid: u32,
}

impl Listener {
    /// Whether this computer's loopback reaches it.
    pub(crate) fn here(&self) -> bool {
        self.at.ip().is_loopback() || self.at.ip().is_unspecified()
    }
}

/// The TCP sockets listening on this computer.
#[cfg(windows)]
pub(crate) fn listeners() -> io::Result<Vec<Listener>> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{MIB_TCP6TABLE_OWNER_PID, MIB_TCPTABLE_OWNER_PID};
    // `AF_INET` and `AF_INET6`, as `GetExtendedTcpTable` takes them.
    const V4: u32 = 2;
    const V6: u32 = 23;
    let port = |port: u32| u16::from_be(port as u16);
    let mut listeners = Vec::new();
    let v4 = tcp_table(V4)?;
    // SAFETY: `tcp_table` filled the buffer with an `MIB_TCPTABLE_OWNER_PID`
    // whose rows it holds whole, and a `Vec<u32>` is aligned for it.
    for row in unsafe { rows::<MIB_TCPTABLE_OWNER_PID, _>(&v4, |table| table.table.as_ptr()) } {
        listeners.push(Listener {
            at: SocketAddr::new(Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes()).into(), port(row.dwLocalPort)),
            pid: row.dwOwningPid,
        });
    }
    // A computer with IPv6 off has no table of it: its IPv4 ports stand.
    let v6 = tcp_table(V6).unwrap_or_else(|error| {
        ferrite_core::log!("listeners: the IPv6 ports this computer listens on could not be read: {error}");
        Vec::new()
    });
    // SAFETY: as above, for an `MIB_TCP6TABLE_OWNER_PID`.
    for row in unsafe { rows::<MIB_TCP6TABLE_OWNER_PID, _>(&v6, |table| table.table.as_ptr()) } {
        listeners.push(Listener {
            at: SocketAddr::new(Ipv6Addr::from(row.ucLocalAddr).into(), port(row.dwLocalPort)),
            pid: row.dwOwningPid,
        });
    }
    Ok(listeners)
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

/// The TCP sockets listening on this computer, from the kernel's tables.
#[cfg(target_os = "linux")]
pub(crate) fn listeners() -> io::Result<Vec<Listener>> {
    ferrite_core::disk::pump::waits();
    let mut listeners = Vec::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        match std::fs::read_to_string(table) {
            Ok(table) => listeners.extend(table.lines().skip(1).filter_map(proc_listener).map(|(at, inode)| Listener { at, inode })),
            // A computer without IPv6 has no `tcp6`.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(listeners)
}

/// The listener a line of `/proc/net/tcp` or `tcp6` is, if it is one:
/// `sl local_address rem_address st tx:rx tr:when retrnsmt uid timeout
/// inode …`, the address hex in the kernel's byte order, a word at a time,
/// the state `0A` for listening.
#[cfg(any(target_os = "linux", test))]
fn proc_listener(line: &str) -> Option<(SocketAddr, u64)> {
    let mut fields = line.split_whitespace();
    let local = fields.nth(1)?;
    if fields.nth(1)? != "0A" {
        return None;
    }
    let inode = fields.nth(5)?.parse().ok()?;
    let (ip, port) = local.split_once(':')?;
    let word = |at: usize| ip.get(at..at + 8).and_then(|word| u32::from_str_radix(word, 16).ok()).map(u32::to_ne_bytes);
    let ip: std::net::IpAddr = match ip.len() {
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
    Some((SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?), inode))
}

/// The TCP sockets listening on this computer, as its `lsof` lists them.
/// Not `netstat`: run by a program that is not Apple's own it ends well
/// and prints nothing (measured, macOS 27).
#[cfg(target_os = "macos")]
pub(crate) fn listeners() -> io::Result<Vec<Listener>> {
    ferrite_core::disk::pump::waits();
    use ferrite_core::spawn::NoConsoleWindow as _;
    let mut lsof = std::process::Command::new("/usr/sbin/lsof");
    lsof.args(["-nP", "-iTCP", "-sTCP:LISTEN", "-Fptn"]).no_console_window();
    // It ends with 1 when nothing listens, so only what it printed is read.
    Ok(lsof_listeners(&String::from_utf8_lossy(&lsof.output()?.stdout))
        .into_iter()
        .map(|(at, pid)| Listener { at, pid })
        .collect())
}

/// The listeners in macOS's `lsof -nP -iTCP -sTCP:LISTEN -Fptn`: a
/// `p412` line for each process, then for each of its listeners a `tIPv4`
/// or `tIPv6` line and `n127.0.0.1:8080`, `n[::1]:8080` or `n*:8080`, `*`
/// for every address of that family.
#[cfg(any(target_os = "macos", test))]
fn lsof_listeners(listed: &str) -> Vec<(SocketAddr, u32)> {
    let (mut v6, mut pid) = (false, None);
    listed
        .lines()
        .filter_map(|line| match line.split_at_checked(1)? {
            ("p", id) => {
                pid = id.parse().ok();
                None
            }
            ("t", family) => {
                v6 = family == "IPv6";
                None
            }
            ("n", name) => {
                let (host, port) = name.rsplit_once(':')?;
                let ip: std::net::IpAddr = match host {
                    "*" if v6 => Ipv6Addr::UNSPECIFIED.into(),
                    "*" => Ipv4Addr::UNSPECIFIED.into(),
                    host => host.trim_start_matches('[').trim_end_matches(']').parse().ok()?,
                };
                Some((SocketAddr::new(ip, port.parse().ok()?), pid?))
            }
            _ => None,
        })
        .collect()
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn listeners() -> io::Result<Vec<Listener>> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "this system's listening ports are not read"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listening_port_is_read_from_the_kernels_table() {
        let v4 = "   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4021 1 0000000000000000 100 0 0 10 0";
        assert_eq!(proc_listener(v4), Some(("127.0.0.1:8080".parse().unwrap(), 4021)));
        let connected = v4.replace(" 0A ", " 01 ");
        assert_eq!(proc_listener(&connected), None, "a connection is no listener");
        let v6 = "   0: 00000000000000000000000001000000:2C6A 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4022 1";
        assert_eq!(proc_listener(v6), Some(("[::1]:11370".parse().unwrap(), 4022)));
        assert_eq!(proc_listener("  sl  local_address rem_address   st tx_queue rx_queue"), None, "its head");
    }

    #[test]
    fn a_listening_port_is_read_from_lsof() {
        let listed = "p412\nf7\ntIPv4\nn127.0.0.1:8095\nf8\ntIPv6\nn*:11434\np977\nf5\ntIPv6\nn[::1]:1234\nf6\ntIPv4\nn*:5000\nf9\ntIPv6\nn[fe80::1%lo0]:6000\n";
        let listeners: Vec<String> = lsof_listeners(listed).iter().map(|(at, pid)| format!("{pid} {at}")).collect();
        assert_eq!(listeners, ["412 127.0.0.1:8095", "412 [::]:11434", "977 [::1]:1234", "977 0.0.0.0:5000"], "one with a zone is at no loopback");
        assert_eq!(lsof_listeners(""), [], "nothing listens");
    }
}

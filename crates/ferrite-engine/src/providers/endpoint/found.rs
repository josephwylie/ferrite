//! The model servers listening on this computer (ADR 0058), found only
//! when the operator asks: each TCP port it listens on at loopback or at
//! every address is asked at once, with no key, what it serves. One that
//! lists models is found; one that wants a key is found only when its
//! kind tells itself with none; anything else is no model server. Only
//! keyless `GET`s are sent, and only to this computer's loopback.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ferrite_core::endpoint::{Address, Found};

use crate::providers::listeners::{listeners, Listener};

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
    match listeners() {
        Ok(listeners) => found(asked_at(&addresses(&listeners)), WITHIN),
        Err(error) => {
            ferrite_core::log!("endpoint: the ports this computer listens on could not be read: {error}");
            Vec::new()
        }
    }
}

/// Where `listeners` listen.
fn addresses(listeners: &[Listener]) -> Vec<SocketAddr> {
    listeners.iter().map(|listener| listener.at).collect()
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

#[cfg(test)]
mod tests {
    use super::super::testing::{closed, headed, routes};
    use super::*;
    use ferrite_core::endpoint::Kind;

    /// A port a test listens on is among those this computer lists, at
    /// the address it listens on. The one test of `listeners` on every
    /// system it reads.
    #[test]
    fn a_port_this_computer_listens_on_is_listed() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let listed = addresses(&listeners().unwrap());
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

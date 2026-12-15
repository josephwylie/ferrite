//! What an Endpoint serves (ADR 0056): the one place Ferrite asks a model
//! server anything. It never asks for inference: the Claude CLI does that.
//! A Session on an Endpoint asks here before its CLI starts, since the CLI
//! retries a refused connection for minutes and then says only "Connection
//! refused"; adding or refreshing one asks here too.

use std::io::Read;
use std::time::Duration;

use ferrite_core::endpoint::{Address, EndpointName};
use ferrite_core::protocol::Withheld;

/// How long an Endpoint's name has to resolve, and then its connection to
/// be made: a server that is up takes one at once.
const REACH: Duration = Duration::from_secs(3);
/// How long the whole ask has: a server that is up answers its model list
/// at once, and one busy with a turn soon after.
const TIMEOUT: Duration = Duration::from_secs(6);
/// The most of a model list read: a list of ids is small.
const LIMIT: u64 = 1024 * 1024;

/// Where a server is asked, as its refusals name it: at the address the
/// operator typed, or through the computer that carries its connections,
/// never at the carried port, which no operator typed.
#[derive(Clone, Copy, Debug)]
pub enum Reached<'a> {
    At(&'a Address),
    Through(&'a str),
}

impl std::fmt::Display for Reached<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Reached::At(address) => write!(f, "at {address}"),
            Reached::Through(home) => write!(f, "through {home}"),
        }
    }
}

/// Why a server did not say what it serves, in words that name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unanswered {
    /// Nothing at its address answered from here: another computer may
    /// reach it.
    NotReached(String),
    /// Something answered, and not with what it serves: a refused key, a
    /// redirect, a page that lists no models.
    Refused(String),
}

impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unanswered::NotReached(why) | Unanswered::Refused(why) => f.write_str(why),
        }
    }
}

impl From<Unanswered> for String {
    fn from(unanswered: Unanswered) -> Self {
        unanswered.to_string()
    }
}

/// The model ids `name` at `address` serves (`GET /v1/models`, OpenAI's and
/// Anthropic's shape: `data[].id`), asked with `key`; or why not.
pub fn models(name: &EndpointName, address: &Address, key: &Withheld) -> Result<Vec<String>, Unanswered> {
    ask(name, address, Reached::At(address), key)
}

/// `models`, asked at `address` and refused in words that name it as
/// `reached`.
fn ask(name: &EndpointName, address: &Address, reached: Reached, key: &Withheld) -> Result<Vec<String>, Unanswered> {
    ferrite_core::machine::remote::configure_tls();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_resolve(Some(REACH))
        .timeout_connect(Some(REACH))
        .timeout_global(Some(TIMEOUT))
        // A redirect would carry `x-api-key` to wherever it points: ureq
        // drops only `Authorization` on the way.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build()
        .into();
    let asked = agent
        .get(format!("{address}/v1/models"))
        .header("Authorization", format!("Bearer {}", key.reveal()))
        .header("x-api-key", key.reveal())
        .call();
    let mut response = match asked {
        Ok(response) if response.status().is_redirection() => {
            let status = response.status().as_u16();
            return Err(Unanswered::Refused(format!("{name} {reached} answered {status} when asked what it serves.")));
        }
        Ok(response) => response,
        Err(ureq::Error::StatusCode(status @ (401 | 403))) => {
            return Err(Unanswered::Refused(format!("{name} {reached} refused the key ({status}).")));
        }
        Err(ureq::Error::StatusCode(status)) => {
            return Err(Unanswered::Refused(format!("{name} {reached} answered {status} when asked what it serves.")));
        }
        Err(error) => {
            let why = match reached {
                Reached::At(address) => format!("{name} did not answer at {address}: {error}."),
                Reached::Through(home) => format!("{name} could not be reached through {home}: {error}."),
            };
            return Err(match unreached(&error) {
                true => Unanswered::NotReached(why),
                false => Unanswered::Refused(why),
            });
        }
    };
    let mut body = String::new();
    let listed = response
        .body_mut()
        .as_reader()
        .take(LIMIT)
        .read_to_string(&mut body)
        .ok()
        .and_then(|_| serde_json::from_str::<serde_json::Value>(&body).ok())
        .and_then(|list| {
            list.get("data")?
                .as_array()?
                .iter()
                .map(|model| model.get("id")?.as_str().map(str::to_owned))
                .collect::<Option<Vec<String>>>()
        });
    listed.ok_or_else(|| Unanswered::Refused(format!("{name} {reached} answered, but with no list of models.")))
}

/// Whether `error` came before a connection to the address was made: no
/// name, or no connection, in time or at all. Anything after is the
/// server's, however slow: another computer would reach the same one.
fn unreached(error: &ureq::Error) -> bool {
    use std::io::ErrorKind;
    match error {
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => true,
        // Each phase has its own deadline, nearer than the whole ask's
        // while the connection is made, so a timeout names its phase.
        ureq::Error::Timeout(timeout) => matches!(timeout, ureq::Timeout::Resolve | ureq::Timeout::Connect),
        ureq::Error::Io(error) => matches!(
            error.kind(),
            ErrorKind::ConnectionRefused
                | ErrorKind::HostUnreachable
                | ErrorKind::NetworkUnreachable
                | ErrorKind::AddrNotAvailable
        ),
        _ => false,
    }
}

/// Whether `name` at `address` serves `model` now: a Session on it starts
/// only then, and otherwise is refused in words that say why, naming the
/// server as `reached`.
pub fn ready(name: &EndpointName, address: &Address, reached: Reached, key: &Withheld, model: &str) -> Result<(), String> {
    let models = ask(name, address, reached, key).map_err(|why| format!("{why} Nothing ran."))?;
    if models.iter().any(|served| served == model) {
        return Ok(());
    }
    let serves = if models.is_empty() {
        "it serves none".to_owned()
    } else {
        format!("it serves {}", models.join(", "))
    };
    Err(format!("{name} {reached} no longer serves {model}: {serves}. Nothing ran."))
}

/// Model servers that stand in for one on this computer.
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use ferrite_core::endpoint::Address;

    /// A model server that answers every request with `status` and
    /// `body`, and hands back each request's head.
    pub fn stub(status: u16, body: &'static str) -> (Address, std::sync::mpsc::Receiver<String>) {
        serve(move || (status, body.to_owned()))
    }

    /// A model server that answers each request with what `answer` says
    /// then, and hands back each request's head.
    pub fn serve(answer: impl Fn() -> (u16, String) + Send + 'static) -> (Address, std::sync::mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = Address::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let (heads, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
                    head.push_str(&line);
                    line.clear();
                }
                let _ = heads.send(head);
                let (status, body) = answer();
                let mut stream = stream;
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (address, heard)
    }

    /// An address nothing listens on.
    pub fn closed() -> Address {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = Address::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        drop(listener);
        address
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{closed, stub};
    use super::*;
    use std::time::Instant;

    fn gpu() -> EndpointName {
        EndpointName::parse("gpu").unwrap()
    }

    #[test]
    fn an_endpoint_is_asked_with_its_key_and_lists_its_ids() {
        let (address, heads) = stub(200, r#"{"data":[{"id":"qwen4"},{"id":"coder"}]}"#);
        let key = Withheld::new("not-a-real-key");
        assert_eq!(models(&gpu(), &address, &key), Ok(vec!["qwen4".into(), "coder".into()]));
        let head = heads.recv().unwrap().to_ascii_lowercase();
        assert!(head.starts_with("get /v1/models "), "{head}");
        assert!(head.contains("authorization: bearer not-a-real-key"), "{head}");
        assert!(head.contains("x-api-key: not-a-real-key"), "{head}");
        assert_eq!(ready(&gpu(), &address, Reached::At(&address), &key, "coder"), Ok(()));
    }

    /// Each refusal names the Endpoint and its address, and comes in well
    /// under the CLI's minutes of retrying.
    #[test]
    fn a_start_is_refused_at_once_by_name() {
        let key = Withheld::new("none");
        let cases = [
            (closed(), "did not answer"),
            (stub(200, r#"{"data":[{"id":"llama"}]}"#).0, "no longer serves qwen4: it serves llama"),
            (stub(401, "{}").0, "refused the key (401)"),
            (stub(200, "not json").0, "no list of models"),
        ];
        for (address, said) in cases {
            let began = Instant::now();
            let refusal = ready(&gpu(), &address, Reached::At(&address), &key, "qwen4").unwrap_err();
            assert!(began.elapsed() < TIMEOUT, "{refusal}");
            assert!(refusal.contains(said), "{refusal}");
            assert!(refusal.starts_with("gpu") && refusal.contains(address.as_str()), "{refusal}");
        }
    }

    /// A redirect is an answer, never followed: its target would get the
    /// key.
    #[test]
    fn a_redirect_is_refused_and_never_followed() {
        use std::io::{BufRead, BufReader, Write};
        let (elsewhere, heard_elsewhere) = stub(200, r#"{"data":[{"id":"qwen4"}]}"#);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = Address::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
                    line.clear();
                }
                let _ = write!(
                    &stream,
                    "HTTP/1.1 302 Found\r\nlocation: {elsewhere}/v1/models\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                );
            }
        });
        let refusal = models(&gpu(), &address, &Withheld::new("not-a-real-key")).unwrap_err();
        assert!(matches!(&refusal, Unanswered::Refused(why) if why.contains("answered 302")), "{refusal:?}");
        assert!(heard_elsewhere.try_recv().is_err(), "the redirect's target heard nothing");
    }

    /// Only an address no connection was made to is not reached; a server
    /// that took the connection refuses, however it then failed: it closed
    /// it unanswered, or it was too slow.
    #[test]
    fn not_reached_is_told_apart_from_a_refusal() {
        let key = Withheld::new("none");
        let nothing = closed();
        assert!(matches!(models(&gpu(), &nothing, &key), Err(Unanswered::NotReached(_))));
        for (address, said) in [
            (stub(401, "{}").0, "refused the key"),
            (stub(500, "{}").0, "answered 500"),
            (stub(200, "not json").0, "no list of models"),
            (taking(false), "did not answer"),
            (taking(true), "did not answer"),
        ] {
            let refusal = models(&gpu(), &address, &key).unwrap_err();
            assert!(matches!(&refusal, Unanswered::Refused(why) if why.contains(said)), "{refusal:?}");
        }
    }

    /// A server that takes each connection and never answers on it: it
    /// holds it open past any deadline when `holds`, and otherwise closes
    /// it at once.
    fn taking(holds: bool) -> Address {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = Address::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming().flatten() {
                if holds {
                    held.push(stream);
                }
            }
        });
        address
    }
}

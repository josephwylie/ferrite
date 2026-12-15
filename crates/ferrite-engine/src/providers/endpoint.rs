//! What an Endpoint serves (ADR 0056), and what it says of itself (ADR
//! 0057): the one place Ferrite asks a model server anything. It never
//! asks for inference: the Claude CLI does that.
//! A Session on an Endpoint asks here before its CLI starts, since the CLI
//! retries a refused connection for minutes and then says only "Connection
//! refused"; adding or refreshing one asks here too.

use std::io::Read;
use std::time::Duration;

use ferrite_core::endpoint::{Address, EndpointName, Kind, Reported};
use ferrite_core::protocol::Withheld;

pub mod found;
mod kinds;

/// How long an Endpoint's name has to resolve, and then its connection to
/// be made: a server that is up takes one at once.
const REACH: Duration = Duration::from_secs(3);
/// How long the whole ask has: a server that is up answers its model list
/// at once, and one busy with a turn soon after.
const TIMEOUT: Duration = Duration::from_secs(6);
/// The most of an answer read: a list of ids is small.
const LIMIT: u64 = 1024 * 1024;

/// How long one ask of a server has: to resolve its name and connect, and
/// in all.
#[derive(Debug, Clone, Copy)]
struct Limits {
    reach: Duration,
    whole: Duration,
}

/// The limits of every ask of an Endpoint.
const ASKED: Limits = Limits {
    reach: REACH,
    whole: TIMEOUT,
};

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

/// A model a server serves, as its `/v1/models` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    /// The id the server knows it by.
    pub id: String,
    /// The context window it reports for it, in tokens, under any name a
    /// server is known to give it: no name is portable.
    pub context: Option<u32>,
}

impl Model {
    fn read(listed: &serde_json::Value) -> Option<Self> {
        let tokens = |value: Option<&serde_json::Value>| {
            value
                .and_then(serde_json::Value::as_u64)
                .and_then(|tokens| u32::try_from(tokens).ok())
                .filter(|tokens| *tokens > 0)
        };
        let context = [
            listed.get("context_length"),
            listed.get("max_model_len"),
            listed.pointer("/meta/n_ctx"),
            listed.get("max_context_length"),
        ]
        .into_iter()
        .find_map(tokens);
        Some(Self {
            id: listed.get("id")?.as_str()?.to_owned(),
            context,
        })
    }
}

/// The models `name` at `address` serves (`GET /v1/models`, OpenAI's and
/// Anthropic's shape: `data[].id`), asked with `key`; or why not.
pub fn models(name: &EndpointName, address: &Address, key: &Withheld) -> Result<Vec<Model>, Unanswered> {
    ask(name, address, Reached::At(address), key)
}

/// What the server at `address`, which just listed `models`, says of
/// itself, asked with `key`: its kind, told with no key; the context
/// window its models report alike, else the one its kind reports; the
/// slots its kind reports; and whether its kind unloads, with what it
/// has loaded listed where its kind's unload reads it. Each is none for
/// any failure: a server need not say.
pub fn reported(address: &Address, key: &Withheld, models: &[Model]) -> Reported {
    let kind = kinds::tell(address, ASKED);
    let (context, slots) = kinds::read(kind, address, Some(key), ASKED);
    Reported {
        kind,
        context: alike(models).or(context),
        slots,
        unloads: kind.is_some_and(|kind| kinds::unloads(kind, address, Some(key), ASKED)),
    }
}

/// The context window every one of `models` reports, when they report
/// the same: a model that reports none differs from one that does.
fn alike(models: &[Model]) -> Option<u32> {
    let mut contexts = models.iter().map(|model| model.context);
    let first = contexts.next()??;
    contexts.all(|context| context == Some(first)).then_some(first)
}

/// Have `name`, at `address` and of `kind`, unload every model it has
/// loaded, asked with `key`: why not, in words, when it did not.
pub fn unload(name: &EndpointName, address: &Address, kind: Kind, key: &Withheld) -> Result<(), String> {
    kinds::unload(kind, address, key, ASKED).map_err(|why| format!("{name} at {address} did not unload its models: {why}"))
}

/// A response as ureq gives it.
type Response = ureq::http::Response<ureq::Body>;

/// An agent within `limits` that never follows a redirect and hands back
/// every status as an answer.
fn agent(limits: Limits) -> ureq::Agent {
    ferrite_core::machine::remote::configure_tls();
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_resolve(Some(limits.reach))
        .timeout_connect(Some(limits.reach))
        .timeout_global(Some(limits.whole))
        // A redirect would carry `x-api-key` to wherever it points: ureq
        // drops only `Authorization` on the way.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .build()
        .into()
}

/// `request` with `key`, when there is one, as a bearer token and as
/// `x-api-key`: a server reads one or the other.
fn keyed<B>(request: ureq::RequestBuilder<B>, key: Option<&Withheld>) -> ureq::RequestBuilder<B> {
    match key {
        Some(key) => request
            .header("Authorization", format!("Bearer {}", key.reveal()))
            .header("x-api-key", key.reveal()),
        None => request,
    }
}

/// `GET <address><path>`, with `key` when there is one, within `limits`.
fn get(address: &Address, path: &str, key: Option<&Withheld>, limits: Limits) -> Result<Response, ureq::Error> {
    keyed(agent(limits).get(format!("{address}{path}")), key).call()
}

/// `POST <address><path>` with the JSON `body` and `key`, within `limits`.
fn post(address: &Address, path: &str, key: &Withheld, body: &serde_json::Value, limits: Limits) -> Result<Response, ureq::Error> {
    keyed(agent(limits).post(format!("{address}{path}")), Some(key))
        .content_type("application/json")
        .send(body.to_string())
}

/// A body as text, at most `LIMIT` of it.
fn read_text(response: &mut Response) -> Option<String> {
    let mut body = String::new();
    response.body_mut().as_reader().take(LIMIT).read_to_string(&mut body).ok()?;
    Some(body)
}

/// A body read as JSON, at most `LIMIT` of it.
fn read_json(response: &mut Response) -> Option<serde_json::Value> {
    serde_json::from_str(&read_text(response)?).ok()
}

/// What `GET <address><path>` answered as JSON with a success, with `key`
/// when there is one; none for anything else.
fn get_json(address: &Address, path: &str, key: Option<&Withheld>, limits: Limits) -> Option<serde_json::Value> {
    let mut response = get(address, path, key, limits).ok().filter(|response| response.status().is_success())?;
    read_json(&mut response)
}

/// `models`, asked at `address` and refused in words that name it as
/// `reached`.
fn ask(name: &EndpointName, address: &Address, reached: Reached, key: &Withheld) -> Result<Vec<Model>, Unanswered> {
    let mut response = match get(address, "/v1/models", Some(key), ASKED) {
        Ok(response) if matches!(response.status().as_u16(), 401 | 403) => {
            let status = response.status().as_u16();
            return Err(Unanswered::Refused(format!("{name} {reached} refused the key ({status}).")));
        }
        Ok(response) if !response.status().is_success() => {
            let status = response.status().as_u16();
            return Err(Unanswered::Refused(format!("{name} {reached} answered {status} when asked what it serves.")));
        }
        Ok(response) => response,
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
    let listed = read_json(&mut response).and_then(|list| listed(&list));
    listed.ok_or_else(|| Unanswered::Refused(format!("{name} {reached} answered, but with no list of models.")))
}

/// The models a `/v1/models` answer lists (OpenAI's and Anthropic's
/// shape: `data[].id`), or none when it is no such list.
fn listed(list: &serde_json::Value) -> Option<Vec<Model>> {
    list.get("data")?.as_array()?.iter().map(Model::read).collect()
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

/// Whether `name` at `address` serves `model` now, and the context window
/// it reports for it: a Session on it starts only then, and otherwise is
/// refused in words that say why, naming the server as `reached`.
pub fn ready(name: &EndpointName, address: &Address, reached: Reached, key: &Withheld, model: &str) -> Result<Option<u32>, String> {
    let models = ask(name, address, reached, key).map_err(|why| format!("{why} Nothing ran."))?;
    if let Some(served) = models.iter().find(|served| served.id == model) {
        return Ok(served.context);
    }
    let serves = if models.is_empty() {
        "it serves none".to_owned()
    } else {
        let ids: Vec<&str> = models.iter().map(|served| served.id.as_str()).collect();
        format!("it serves {}", ids.join(", "))
    };
    Err(format!("{name} {reached} no longer serves {model}: {serves}. Nothing ran."))
}

/// Model servers that stand in for one on this computer.
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use std::io::{BufRead, BufReader, Read, Write};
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
        routes(move |_| answer())
    }

    /// A model server that answers each request with what `answer` makes
    /// of its path, and hands back each request's head, then its body.
    pub fn routes(answer: impl Fn(&str) -> (u16, String) + Send + 'static) -> (Address, std::sync::mpsc::Receiver<String>) {
        headed("", answer)
    }

    /// `routes`, its every answer carrying the header line `header` too
    /// (`server: llama.cpp`), when it is not blank.
    pub fn headed(header: &'static str, answer: impl Fn(&str) -> (u16, String) + Send + 'static) -> (Address, std::sync::mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = Address::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let (heads, heard) = std::sync::mpsc::channel();
        let header = match header {
            "" => String::new(),
            header => format!("{header}\r\n"),
        };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
                    head.push_str(&line);
                    line.clear();
                }
                let length = head
                    .lines()
                    .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|length| length.trim().to_owned()))
                    .and_then(|length| length.parse().ok())
                    .unwrap_or(0);
                let mut sent = vec![0; length];
                if length > 0 && reader.read_exact(&mut sent).is_ok() {
                    head.push_str("\r\n");
                    head.push_str(&String::from_utf8_lossy(&sent));
                }
                let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                let _ = heads.send(head);
                let (status, body) = answer(&path);
                let mut stream = stream;
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n{header}content-length: {}\r\nconnection: close\r\n\r\n{body}",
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
        let ids: Vec<String> = models(&gpu(), &address, &key).unwrap().into_iter().map(|model| model.id).collect();
        assert_eq!(ids, ["qwen4", "coder"]);
        let head = heads.recv().unwrap().to_ascii_lowercase();
        assert!(head.starts_with("get /v1/models "), "{head}");
        assert!(head.contains("authorization: bearer not-a-real-key"), "{head}");
        assert!(head.contains("x-api-key: not-a-real-key"), "{head}");
        assert_eq!(ready(&gpu(), &address, Reached::At(&address), &key, "coder"), Ok(None), "no context window reported");
    }

    /// A model's context window is read under each name a server is known
    /// to give it; the start is told the one its model reports.
    #[test]
    fn a_model_reports_its_context_window_under_any_known_name() {
        // As the operator's llama.cpp server answers, trimmed.
        const LLAMA: &str = r#"{"object":"list","data":[{"id":"qwen4-35b-a3b-ud-iq4_xs","object":"model","status":{"value":"loaded"},"max_model_len":131072,"context_length":131072,"max_context_length":131072,"meta":{"n_ctx":131072}}]}"#;
        let (address, _) = stub(200, LLAMA);
        let key = Withheld::new("none");
        assert_eq!(ready(&gpu(), &address, Reached::At(&address), &key, "qwen4-35b-a3b-ud-iq4_xs"), Ok(Some(131_072)));
        for (listed, context) in [
            (r#"{"id":"m","max_model_len":32768}"#, Some(32_768)),
            (r#"{"id":"m","meta":{"n_ctx":8192,"n_ctx_train":262144}}"#, Some(8_192)),
            (r#"{"id":"m","max_context_length":4096}"#, Some(4_096)),
            (r#"{"id":"m","meta":{"n_ctx_train":262144}}"#, None),
            (r#"{"id":"m","context_length":0}"#, None),
            (r#"{"id":"m","context_length":"big"}"#, None),
        ] {
            let read = Model::read(&serde_json::from_str(listed).unwrap()).unwrap();
            assert_eq!(read.context, context, "{listed}");
        }
    }

    /// A server says its kind, what its kind reports of its context window
    /// and slots, and whether it unloads, asked with its key; its models' own context
    /// window wins when they report one alike. One that says nothing, or
    /// answers something else, says none.
    #[test]
    fn a_server_says_its_kind_context_and_slots_or_nothing() {
        use super::testing::headed;
        use std::num::NonZeroU32;
        let key = Withheld::new("not-a-real-key");
        let model = |context| Model { id: "qwen4".into(), context };
        let (llama, heads) = headed("server: llama.cpp", |path| match path {
            "/props" => (200, r#"{"total_slots":2,"default_generation_settings":{"n_ctx":65536}}"#.into()),
            _ => (200, "{}".into()),
        });
        let said = reported(&llama, &key, &[model(None)]);
        assert_eq!(said, Reported { kind: Some(Kind::LlamaCpp), context: Some(65_536), slots: NonZeroU32::new(2), unloads: false });
        let (polystrata, _) = super::testing::routes(|path| match path {
            "/health" => (200, r#"{"status":"ok","service":"strata"}"#.into()),
            _ => (404, "{}".into()),
        });
        assert!(reported(&polystrata, &key, &[]).unloads, "its kind unloads, and it says so");
        let props = heads.try_iter().find(|head| head.starts_with("GET /props ")).expect("its props were read");
        assert!(props.contains("x-api-key: not-a-real-key"), "{props}");
        assert_eq!(reported(&llama, &key, &[model(Some(8_192)), model(Some(8_192))]).context, Some(8_192), "its models' own");
        assert_eq!(reported(&llama, &key, &[model(Some(8_192)), model(None)]).context, Some(65_536), "not alike");
        for (status, body) in [(404, "{}"), (200, r#"{"total_slots":0}"#), (200, "not json"), (200, r#"{"total_slots":4}"#)] {
            assert_eq!(reported(&stub(status, body).0, &key, &[]), Reported::default(), "{status} {body}: no kind, nothing read");
        }
        assert_eq!(reported(&closed(), &key, &[]), Reported::default(), "nothing there");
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

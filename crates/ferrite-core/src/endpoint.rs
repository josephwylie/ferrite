//! A model server the operator hosts (CONTEXT.md: Endpoint, ADR 0056): an
//! Account of the Claude Provider, whose CLI drives it, with an address and
//! a key where a subscription has a token. A model it serves is written
//! `@<name>/<model>` wherever a model is written, so the model alone decides
//! which server, and so which credential, a Session runs on.

use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

use crate::account::{Account, AccountId};
use crate::provider::Provider;
use crate::server::ServerId;
use crate::ModelInfo;

/// The longest name an Endpoint takes.
pub const NAME_MAX: usize = 32;

/// An Endpoint's identity: `[a-z0-9][a-z0-9-]{0,31}`, never renamed. It is
/// its record's `AccountId` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EndpointName(String);

impl EndpointName {
    /// `name` as it is written in a model, or why it is not one.
    pub fn parse(name: &str) -> Result<Self, String> {
        let mut bytes = name.bytes();
        let first = bytes.next().is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        let rest = bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        if first && rest && name.len() <= NAME_MAX {
            Ok(Self(name.to_owned()))
        } else {
            Err(format!(
                "{name:?} is no server name: names are lowercase letters, digits and hyphens, at most {NAME_MAX}"
            ))
        }
    }

    /// The name the operator typed, made one: lowercased, each run of other
    /// characters a hyphen (`Qwen4 PC` is `qwen4-pc`).
    pub fn slug(typed: &str) -> Result<Self, String> {
        let mut slug = String::new();
        for char in typed.trim().chars() {
            if char.is_ascii_alphanumeric() {
                slug.push(char.to_ascii_lowercase());
            } else if !slug.is_empty() && !slug.ends_with('-') {
                slug.push('-');
            }
        }
        slug.truncate(NAME_MAX);
        let slug = slug.trim_end_matches('-');
        if slug.is_empty() {
            return Err("Give the server a name of letters or digits.".into());
        }
        Self::parse(slug)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Its record's id in the set every linked computer holds.
    pub fn account_id(&self) -> AccountId {
        AccountId::new(self.0.clone())
    }

    /// The model `model` it serves, as a Thread's model names it.
    pub fn model(&self, model: &str) -> String {
        format!("@{}/{model}", self.0)
    }
}

impl std::fmt::Display for EndpointName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where an Endpoint answers: `http(s)://host[:port]`, made one as it is
/// given. The Claude CLI adds `/v1` itself, so a trailing `/v1` is dropped.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Address(String);

impl Address {
    /// `typed` made an address, or why it is not one.
    pub fn parse(typed: &str) -> Result<Self, String> {
        let refused = || format!("{typed:?} is no address: give one like http://100.64.0.7:8080, without /v1.");
        let url = url::Url::parse(typed.trim()).map_err(|_| refused())?;
        let path = url.path().trim_end_matches('/');
        let plain = matches!(url.scheme(), "http" | "https")
            && (path.is_empty() || path == "/v1")
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none();
        let host = url.host_str().filter(|_| plain).ok_or_else(refused)?;
        let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
        Ok(Self(format!("{}://{host}{port}", url.scheme())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn host(&self) -> Option<url::Host<String>> {
        url::Url::parse(&self.0).ok().and_then(|url| url.host().map(|host| host.to_owned()))
    }

    /// Whether it is its own computer's loopback (`127.0.0.0/8`,
    /// `localhost`, `[::1]`): only that computer can dial it.
    pub fn is_loopback(&self) -> bool {
        match self.host() {
            Some(url::Host::Domain(name)) => name == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
    }

    /// Whether it is every computer's own by its look alone: loopback or
    /// the unspecified address. No computer can call it its own, so none
    /// need be asked whose it is.
    pub fn is_everyones(&self) -> bool {
        let unspecified = match self.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_unspecified(),
            Some(url::Host::Ipv6(ip)) => ip.is_unspecified(),
            _ => false,
        };
        unspecified || self.is_loopback()
    }

    /// Whose address it is, as this computer tells from its own addresses
    /// alone, never asking what listens there: its host, or each address
    /// its name resolves to here, is one this computer can bind.
    pub fn whose(&self) -> Whose {
        use std::net::{IpAddr, ToSocketAddrs, UdpSocket};
        let ips: Vec<IpAddr> = match self.host() {
            Some(url::Host::Ipv4(ip)) => vec![ip.into()],
            Some(url::Host::Ipv6(ip)) => vec![ip.into()],
            Some(url::Host::Domain(name)) => (name.as_str(), 0)
                .to_socket_addrs()
                .map(|resolved| resolved.map(|address| address.ip()).collect())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let everyones = |ip: &IpAddr| ip.is_loopback() || ip.is_unspecified();
        // A socket binds only to an address of this computer's own.
        if ips.iter().any(|ip| !everyones(ip) && UdpSocket::bind((*ip, 0)).is_ok()) {
            Whose::Here
        } else if !ips.is_empty() && ips.iter().all(everyones) {
            Whose::Everywhere
        } else {
            Whose::Elsewhere
        }
    }

    /// The same scheme on this computer's `127.0.0.1:port`: where a
    /// connection carried to its home is listened for on another computer.
    pub fn carried_at(&self, port: u16) -> Address {
        let scheme = self.0.split_once("://").map_or("http", |(scheme, _)| scheme);
        Self(format!("{scheme}://127.0.0.1:{port}"))
    }

    /// Its host and port, as a TCP connection is made to it: the scheme's
    /// port when it names none.
    pub fn target(&self) -> String {
        let url = url::Url::parse(&self.0).expect("an address is a URL");
        let host = url.host_str().unwrap_or_default();
        format!("{host}:{}", url.port_or_known_default().unwrap_or(80))
    }
}

impl TryFrom<String> for Address {
    type Error = String;
    fn try_from(typed: String) -> Result<Self, String> {
        Self::parse(&typed)
    }
}

impl From<Address> for String {
    fn from(address: Address) -> Self {
        address.0
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whose an address is, as one computer tells it (`Address::whose`): what
/// decides an Endpoint's home (ADR 0057).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Whose {
    /// One of this computer's own network addresses, or a name for one: a
    /// server there runs on this computer.
    Here,
    /// Loopback, or the unspecified address: every computer's own, so the
    /// server is on whichever computer reaches it.
    Everywhere,
    /// None of this computer's, or a name it does not resolve.
    #[serde(other)]
    Elsewhere,
}

/// What an Endpoint's record says beyond its name. Its key is kept beside
/// it, by its name, on each computer that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub address: Address,
    /// The model ids it served when last asked, as it names them.
    pub models: Vec<String>,
    /// Its context window in tokens, when the operator gave one; else a
    /// Session runs with the one its model reports as it starts, if any:
    /// the CLI takes an id it does not know for a 1M window.
    pub context: Option<u32>,
    /// When it was added, in milliseconds since the epoch.
    pub made_ms: i64,
    /// The computer whose own address it is, else the first that reached
    /// it (ADR 0057): wake, rest and slots are decided there alone.
    pub home: ServerId,
}

/// How its home hosts an Endpoint: kept by the home alone, beside its
/// record, and never sent to another Server. A command a computer runs is
/// that computer's own (ADR 0050).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hosting {
    /// How many Sessions use it at once, across every computer: none is
    /// as many as the server reports (`Reported::slots`), else no limit.
    pub slots: Option<NonZeroU32>,
    /// How its server is rested once unused, and woken: none, and it is
    /// neither.
    pub power: Option<Power>,
}

/// What an Endpoint's server said of itself when its home last asked what
/// it serves: kept by the home beside its hosting, never typed, never
/// carried. What the operator typed wins over each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reported {
    /// Which server it is, when it told without a key (ADR 0058).
    pub kind: Option<Kind>,
    /// The context window its models report, when they report one alike,
    /// else the one its kind reports.
    pub context: Option<u32>,
    /// How many requests it serves at once.
    pub slots: Option<NonZeroU32>,
    /// Ferrite can have it unload its models (`Power::Unload`), asked with
    /// its key (ADR 0058).
    pub unloads: bool,
}

/// Which model server one is, as Ferrite tells them apart without a key
/// (ADR 0058): what decides how it reports its context window and slots,
/// and whether Ferrite can have it unload its models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    PolyStrata,
    LlamaCpp,
    Ollama,
    LmStudio,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::PolyStrata, Kind::LlamaCpp, Kind::Ollama, Kind::LmStudio];

    /// Its name on the wire and in a file.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::PolyStrata => "polystrata",
            Kind::LlamaCpp => "llama_cpp",
            Kind::Ollama => "ollama",
            Kind::LmStudio => "lm_studio",
        }
    }

    /// The kind named `wire`: none for a name this build does not know.
    pub fn named(wire: &str) -> Option<Kind> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == wire)
    }
}

/// Its name as its makers write it.
impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Kind::PolyStrata => "PolyStrata",
            Kind::LlamaCpp => "llama.cpp",
            Kind::Ollama => "Ollama",
            Kind::LmStudio => "LM Studio",
        })
    }
}

/// An optional `Kind` on the wire, by `#[serde(with)]`: a kind a later
/// build names is none here, never a message refused.
pub mod kind_on_the_wire {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::Kind;

    pub fn serialize<S: Serializer>(kind: &Option<Kind>, serializer: S) -> Result<S::Ok, S::Error> {
        match kind {
            Some(kind) => serializer.serialize_some(kind.as_str()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Kind>, D::Error> {
        let named = Option::<String>::deserialize(deserializer)?;
        Ok(named.as_deref().and_then(Kind::named))
    }
}

/// A model server found listening on a computer (ADR 0058), as it said
/// with no key: what an add of it starts from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    /// Where it answers: its port on that computer's loopback.
    pub address: Address,
    #[serde(default, with = "kind_on_the_wire", skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    /// The model ids it serves; none when it is `keyed`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// The context window it reports, as `Reported::context` is read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<NonZeroU32>,
    /// It says what it serves only with a key: it was found by its kind,
    /// and adding it takes the key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keyed: bool,
    /// Ferrite can have it unload its models (`Power::Unload`), as far as
    /// it said with no key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unloads: bool,
}

/// Where a server its home rests stands (ADR 0058), as the home tells
/// windows: told again only when it changes, so a window counts down to
/// `Due` itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Resting {
    /// A Session holds a place on it, or waits for one.
    InUse,
    /// Unused since its last place was given back: rested at `at_ms`,
    /// milliseconds since the epoch on its home's clock, unless a place is
    /// taken first.
    Due { at_ms: i64 },
    /// Rested since it was last used: its models unloaded, or its stop
    /// command ran.
    Rested,
    /// A state a later build tells: nothing known.
    #[serde(other)]
    Unknown,
}

/// Why a place on a server is given back (ADR 0058). A park leaves the
/// server unused at once, so its home rests it then; any other way waits
/// its idle minutes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GivenBack {
    /// Its Thread was parked.
    Parked,
    /// Its Session ended any other way: it settled, it ended on its own,
    /// or its wait was given up. A reason a later build names reads so.
    #[default]
    #[serde(other)]
    Ended,
}

impl GivenBack {
    /// Whether it is `Ended`, which the wire leaves out.
    pub fn is_ended(&self) -> bool {
        *self == GivenBack::Ended
    }
}

/// How an Endpoint's server is rested once unused, and woken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Power {
    /// Ferrite has it unload its models once unused for `idle_minutes`,
    /// freeing its GPU (ADR 0058): it loads them again at its next
    /// request, so nothing starts it. Only for a server whose kind
    /// unloads, which its home checks as it keeps it.
    Unload { idle_minutes: NonZeroU32 },
    /// The operator's commands: `start` wakes it, and `stop`, when given,
    /// rests it.
    Commands { start: Command, stop: Option<Stop> },
}

/// How an Endpoint's server is stopped once it has been unused for
/// `idle_minutes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    pub command: Command,
    pub idle_minutes: NonZeroU32,
}

/// A line the home's shell runs, as Settings `commands` run one: never
/// blank, one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command(String);

impl Command {
    pub fn parse(typed: &str) -> Result<Self, String> {
        let line = typed.trim();
        if line.is_empty() || line.contains(['\n', '\r']) {
            return Err(format!("{typed:?} is no command: give one line for the shell."));
        }
        Ok(Self(line.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The process that runs it.
    pub fn process(&self) -> std::process::Command {
        crate::user_commands::shell(&self.0)
    }
}

impl std::fmt::Display for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// `slots` as typed: none is no limit, and zero none at all.
fn slots(slots: Option<u32>) -> Result<Option<NonZeroU32>, String> {
    match slots {
        Some(0) => Err("Give at least one slot, or none for no limit.".into()),
        slots => Ok(slots.and_then(NonZeroU32::new)),
    }
}

impl Hosting {
    /// The hosting `slots`, `start`, `stop` and `idle_minutes` say, as a
    /// window types them or a file keeps them: or why they are none. No
    /// stop without a start, nor an idle time without a stop.
    pub fn parse(slots: Option<u32>, start: Option<&str>, stop: Option<&str>, idle_minutes: Option<u32>) -> Result<Self, String> {
        let typed = |line: Option<&str>| line.map(str::trim).filter(|line| !line.is_empty()).map(Command::parse).transpose();
        let slots = self::slots(slots)?;
        let (start, stop) = (typed(start)?, typed(stop)?);
        let stop = match (stop, idle_minutes.map(NonZeroU32::new)) {
            (None, None) => None,
            (None, Some(_)) => return Err("An idle time stops the server only with a stop command.".into()),
            (Some(_), None | Some(None)) => return Err("Give how many idle minutes pass before the stop command runs.".into()),
            (Some(command), Some(Some(idle_minutes))) => Some(Stop { command, idle_minutes }),
        };
        let power = match (start, stop) {
            (None, Some(_)) => return Err("A stop command needs a start command.".into()),
            (None, None) => None,
            (Some(start), stop) => Some(Power::Commands { start, stop }),
        };
        Ok(Self { slots, power })
    }

    /// The hosting that frees its server's GPU once it has been unused
    /// for `idle_minutes`, with `slots`: or why not.
    pub fn unloading(slots: Option<u32>, idle_minutes: Option<u32>) -> Result<Self, String> {
        let idle_minutes = idle_minutes
            .and_then(NonZeroU32::new)
            .ok_or("Give how many idle minutes pass before the GPU is freed.")?;
        Ok(Self {
            slots: self::slots(slots)?,
            power: Some(Power::Unload { idle_minutes }),
        })
    }

    /// Its start command, when the operator's commands wake its server.
    pub fn start(&self) -> Option<&Command> {
        match &self.power {
            Some(Power::Commands { start, .. }) => Some(start),
            _ => None,
        }
    }

    /// Its stop command and the idle minutes after which it runs.
    pub fn stop(&self) -> Option<&Stop> {
        match &self.power {
            Some(Power::Commands { stop, .. }) => stop.as_ref(),
            _ => None,
        }
    }

    /// The idle minutes after which Ferrite frees its server's GPU, when
    /// it does.
    pub fn unloads_after(&self) -> Option<NonZeroU32> {
        match self.power {
            Some(Power::Unload { idle_minutes }) => Some(idle_minutes),
            _ => None,
        }
    }
}

/// A model an Endpoint serves, as a Thread's model names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Served<'a> {
    pub endpoint: EndpointName,
    /// The id the server knows it by.
    pub model: &'a str,
}

impl<'a> Served<'a> {
    /// Whether `model` is written as a served one (`@gpu/qwen`): such a
    /// model is never passed on as a plain one, whatever else it says.
    pub fn written(model: &str) -> bool {
        model.starts_with('@')
    }

    /// Which Endpoint serves `model` on `provider`: none for a plain model,
    /// or why a model written as a served one is not. A model that starts
    /// with `@` never runs as a plain one.
    pub fn parse(provider: Provider, model: &'a str) -> Result<Option<Self>, String> {
        if !Self::written(model) {
            return Ok(None);
        }
        let written = &model[1..];
        if provider != Provider::Claude {
            return Err(format!(
                "{model} is a self-hosted model, which runs on Claude, not on {provider}."
            ));
        }
        let (name, id) = written
            .split_once('/')
            .filter(|(_, id)| !id.is_empty())
            .ok_or_else(|| format!("{model} names no model: write @<server>/<model>."))?;
        Ok(Some(Self {
            endpoint: EndpointName::parse(name)?,
            model: id,
        }))
    }

    /// `parse`, for an optional model: `None` is the provider's default,
    /// which no Endpoint serves.
    pub fn of(provider: Provider, model: Option<&'a str>) -> Result<Option<Self>, String> {
        model.map_or(Ok(None), |model| Self::parse(provider, model))
    }

    /// The account it runs on: its Endpoint's.
    pub fn account(&self) -> Account {
        Account::Held(self.endpoint.account_id())
    }
}

/// `model` as a Session is told it: a served model's id on its server, else
/// as written. The whole `@name/model` is what is kept and shown.
pub fn to_session(provider: Provider, model: &str) -> Result<&str, String> {
    Ok(match Served::parse(provider, model)? {
        Some(served) => served.model,
        None => model,
    })
}

/// The catalog rows the Endpoint `name` adds: one per model it serves, its
/// id as the server names it, with Claude's effort ladder: the CLI sends
/// the chosen level, and a server that does not read it ignores it.
pub fn rows(name: &EndpointName, models: &[String]) -> Vec<ModelInfo> {
    models
        .iter()
        .map(|model| ModelInfo {
            value: name.model(model),
            display: model.clone(),
            detail: String::new(),
            resolved: None,
            efforts: crate::models::CLAUDE_EFFORTS.iter().map(|effort| (*effort).to_string()).collect(),
            default_effort: None,
            endpoint: Some(name.to_string()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_name_is_slugged_and_a_written_one_is_strict() {
        for (typed, slug) in [
            ("Qwen4 PC", "qwen4-pc"),
            ("  gpu  ", "gpu"),
            ("Studio PC (GPU)", "studio-pc-gpu"),
            ("-x-", "x"),
            ("4090", "4090"),
        ] {
            assert_eq!(EndpointName::slug(typed).unwrap().as_str(), slug, "{typed}");
        }
        assert!(EndpointName::slug("  ¿?  ").is_err());
        assert_eq!(EndpointName::slug(&"a".repeat(40)).unwrap().as_str().len(), NAME_MAX);
        for strict in ["Gpu", "-gpu", "gpu box", "", "gpu/x"] {
            assert!(EndpointName::parse(strict).is_err(), "{strict:?}");
        }
        assert!(EndpointName::parse(&"a".repeat(33)).is_err());
        assert!(EndpointName::parse("gpu-2").is_ok());
    }

    #[test]
    fn a_loopback_address_is_its_computers_alone() {
        for loopback in ["http://127.0.0.1:8080", "http://127.4.5.6", "http://localhost:8080", "https://LOCALHOST", "http://[::1]:8080"] {
            assert!(Address::parse(loopback).unwrap().is_loopback(), "{loopback}");
        }
        for network in ["http://100.64.0.7:8080", "https://gpu.example.com", "http://[fd00::1]:8080", "http://localhost.example.com"] {
            assert!(!Address::parse(network).unwrap().is_loopback(), "{network}");
        }
        assert_eq!(Address::parse("http://localhost:8080").unwrap().carried_at(51234).as_str(), "http://127.0.0.1:51234");
        assert_eq!(Address::parse("https://[::1]:8080").unwrap().carried_at(9).as_str(), "https://127.0.0.1:9");
        assert_eq!(Address::parse("http://127.0.0.1:8080").unwrap().target(), "127.0.0.1:8080");
        assert_eq!(Address::parse("https://localhost").unwrap().target(), "localhost:443");
        assert_eq!(Address::parse("http://[::1]:8080").unwrap().target(), "[::1]:8080");
    }

    /// An address is this computer's when it is one of its own network
    /// addresses, every computer's when it is loopback or unspecified,
    /// which its look alone tells, and otherwise another's.
    #[test]
    fn an_address_says_whose_it_is() {
        let address = |host: &str| Address::parse(&format!("http://{host}:8080")).unwrap();
        for everyones in ["127.0.0.1", "127.4.5.6", "localhost", "[::1]", "0.0.0.0", "[::]"] {
            assert_eq!(address(everyones).whose(), Whose::Everywhere, "{everyones}");
            assert!(address(everyones).is_everyones(), "{everyones}");
        }
        // TEST-NET-1 and documentation IPv6 are never a computer's own.
        for elsewhere in ["192.0.2.1", "[2001:db8::1]"] {
            assert_eq!(address(elsewhere).whose(), Whose::Elsewhere, "{elsewhere}");
            assert!(!address(elsewhere).is_everyones(), "{elsewhere}");
        }
        let own = address(&this_computers_address().to_string());
        assert_eq!(own.whose(), Whose::Here);
        assert!(!own.is_everyones());
    }

    /// One of this computer's own network addresses: the one a datagram
    /// to TEST-NET-1 would leave from. Connecting a UDP socket sends
    /// nothing.
    fn this_computers_address() -> std::net::IpAddr {
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        socket.connect("192.0.2.1:9").expect("a route off this computer");
        socket.local_addr().unwrap().ip()
    }

    /// Hosting takes no stop without a start, no idle time without a stop,
    /// no stop without an idle time, and no zero slots.
    #[test]
    fn hosting_is_whole_or_refused() {
        assert_eq!(Hosting::parse(None, None, None, None), Ok(Hosting::default()));
        assert_eq!(Hosting::parse(None, Some("  "), Some(""), None), Ok(Hosting::default()), "blank is none");
        let whole = Hosting::parse(Some(4), Some("qwen4 start"), Some("qwen4 stop"), Some(15)).unwrap();
        assert_eq!(whole.slots.map(NonZeroU32::get), Some(4));
        assert_eq!(whole.start().map(Command::as_str), Some("qwen4 start"));
        let stop = whole.stop().unwrap();
        assert_eq!((stop.command.as_str(), stop.idle_minutes.get()), ("qwen4 stop", 15));
        assert_eq!(whole.unloads_after(), None);
        let started = Hosting::parse(None, Some("qwen4 start"), None, None).unwrap();
        assert!(started.start().is_some() && started.stop().is_none());
        let freed = Hosting::unloading(Some(2), Some(10)).unwrap();
        assert_eq!((freed.unloads_after().map(NonZeroU32::get), freed.start(), freed.stop()), (Some(10), None, None));
        for idle in [None, Some(0)] {
            assert!(Hosting::unloading(None, idle).unwrap_err().contains("idle minutes"), "{idle:?}");
        }
        assert!(Hosting::unloading(Some(0), Some(10)).unwrap_err().contains("at least one slot"));
        for (slots, start, stop, idle, said) in [
            (Some(0), None, None, None, "at least one slot"),
            (None, None, Some("qwen4 stop"), Some(5), "needs a start"),
            (None, Some("qwen4 start"), None, Some(5), "only with a stop"),
            (None, Some("qwen4 start"), Some("qwen4 stop"), None, "idle minutes"),
            (None, Some("qwen4 start"), Some("qwen4 stop"), Some(0), "idle minutes"),
            (None, Some("a\nb"), None, None, "one line"),
        ] {
            let refused = Hosting::parse(slots, start, stop, idle).unwrap_err();
            assert!(refused.contains(said), "{refused}");
        }
    }

    /// A server Ferrite unloads runs none of the operator's commands: a
    /// window that sends both is refused in words, and either way goes
    /// over the wire and back whole.
    #[test]
    fn a_server_is_rested_by_ferrite_or_by_commands_never_both() {
        use crate::protocol::WireHosting;
        let freed = WireHosting { idle_minutes: Some(10), unloads: true, ..WireHosting::default() };
        assert_eq!(freed.to_core(), Hosting::unloading(None, Some(10)));
        for (start, stop) in [(Some("qwen4 start"), None), (None, Some("qwen4 stop"))] {
            let both = WireHosting { start: start.map(Into::into), stop: stop.map(Into::into), ..freed.clone() };
            assert!(both.to_core().unwrap_err().contains("no start or stop command"), "{both:?}");
        }
        let blank = WireHosting { start: Some("  ".into()), ..freed.clone() };
        assert!(blank.to_core().is_ok(), "a blank line is none");
        for hosting in [
            Hosting::unloading(Some(2), Some(10)).unwrap(),
            Hosting::parse(Some(4), Some("qwen4 start"), Some("qwen4 stop"), Some(15)).unwrap(),
            Hosting::parse(None, Some("qwen4 start"), None, None).unwrap(),
            Hosting::default(),
        ] {
            assert_eq!(WireHosting::from(&hosting).to_core(), Ok(hosting));
        }
    }

    /// Each kind goes by its wire name and back; one a later build names
    /// is no kind here, and the message it came in still reads.
    #[test]
    fn a_kind_this_build_does_not_know_is_none() {
        use crate::protocol::WireReported;
        for kind in Kind::ALL {
            let sent = serde_json::to_string(&WireReported { kind: Some(kind), ..WireReported::default() }).unwrap();
            assert_eq!(serde_json::from_str::<WireReported>(&sent).unwrap().kind, Some(kind), "{sent}");
        }
        let later: WireReported = serde_json::from_str(r#"{"kind":"vllm","slots":2}"#).unwrap();
        assert_eq!((later.kind, later.slots), (None, Some(2)));
        assert_eq!(Kind::LlamaCpp.to_string(), "llama.cpp");
    }

    /// A rest is told as the moment it is due; a state a later build tells
    /// reads as nothing known, and the message it came in still reads.
    #[test]
    fn a_rest_this_build_does_not_know_is_unknown() {
        let due: Resting = serde_json::from_str(r#"{"state":"due","at_ms":1796000600000}"#).unwrap();
        assert_eq!(due, Resting::Due { at_ms: 1_796_000_600_000 });
        let later: Resting = serde_json::from_str(r#"{"state":"draining","left":2}"#).unwrap();
        assert_eq!(later, Resting::Unknown);
    }

    /// A place given back says why by name; a reason a later build names
    /// reads as ended, so the server waits its idle minutes.
    #[test]
    fn a_reason_this_build_does_not_know_is_ended() {
        assert_eq!(serde_json::to_string(&GivenBack::Parked).unwrap(), r#""parked""#);
        assert_eq!(serde_json::from_str::<GivenBack>(r#""parked""#).unwrap(), GivenBack::Parked);
        assert_eq!(serde_json::from_str::<GivenBack>(r#""switched""#).unwrap(), GivenBack::Ended);
    }

    #[test]
    fn an_address_is_its_origin_without_v1() {
        for (typed, address) in [
            ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("http://127.0.0.1:8080/", "http://127.0.0.1:8080"),
            ("http://127.0.0.1:8080/v1", "http://127.0.0.1:8080"),
            ("http://127.0.0.1:8080/v1/", "http://127.0.0.1:8080"),
            ("https://GPU.example.com", "https://gpu.example.com"),
            ("http://[::1]:8080", "http://[::1]:8080"),
        ] {
            assert_eq!(Address::parse(typed).unwrap().as_str(), address, "{typed}");
        }
        for refused in [
            "127.0.0.1:8080",
            "ftp://host",
            "http://host/v1/messages",
            "http://host/api",
            "http://host?x=1",
            "http://user:pw@host",
            "",
        ] {
            assert!(Address::parse(refused).is_err(), "{refused:?}");
        }
    }

    /// A model answers one of three ways: plain, served, or refused in words.
    #[test]
    fn a_model_is_plain_served_or_refused() {
        assert_eq!(Served::parse(Provider::Claude, "opus[1m]"), Ok(None));
        assert_eq!(Served::parse(Provider::Codex, "gpt-6-astra"), Ok(None));
        let served = Served::parse(Provider::Claude, "@gpu/Qwen4-35B-A3B").unwrap().unwrap();
        assert_eq!((served.endpoint.as_str(), served.model), ("gpu", "Qwen4-35B-A3B"));
        assert_eq!(served.account(), Account::Held(AccountId::new("gpu")));
        let nested = Served::parse(Provider::Claude, "@gpu/Qwen/Qwen3-Coder").unwrap().unwrap();
        assert_eq!(nested.model, "Qwen/Qwen3-Coder");
        for malformed in ["@gpu", "@gpu/", "@/x", "@GPU/x", "@"] {
            assert!(Served::parse(Provider::Claude, malformed).is_err(), "{malformed}");
            assert!(to_session(Provider::Claude, malformed).is_err(), "{malformed} never reaches a Session");
        }
        let elsewhere = Served::parse(Provider::Codex, "@gpu/x").unwrap_err();
        assert!(elsewhere.contains("Claude") && elsewhere.contains("Codex"), "{elsewhere}");
        assert_eq!(to_session(Provider::Claude, "@gpu/x"), Ok("x"));
        assert_eq!(to_session(Provider::Claude, "sonnet"), Ok("sonnet"));
    }

    #[test]
    fn an_endpoints_rows_keep_its_ids_and_name_it() {
        let name = EndpointName::parse("gpu").unwrap();
        let rows = rows(&name, &["Qwen4-35B-A3B".into()]);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].value.as_str(), rows[0].display.as_str()), ("@gpu/Qwen4-35B-A3B", "Qwen4-35B-A3B"));
        assert_eq!(rows[0].endpoint.as_deref(), Some("gpu"));
        assert_eq!(rows[0].efforts, ["low", "medium", "high", "xhigh", "max"]);
    }
}

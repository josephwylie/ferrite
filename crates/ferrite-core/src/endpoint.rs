//! A model server the operator hosts (CONTEXT.md: Endpoint, ADR 0056): an
//! Account of the Claude Provider, whose CLI drives it, with an address and
//! a key where a subscription has a token. A model it serves is written
//! `@<name>/<model>` wherever a model is written, so the model alone decides
//! which server, and so which credential, a Session runs on.

use serde::{Deserialize, Serialize};

use crate::account::{Account, AccountId};
use crate::provider::Provider;
use crate::ModelInfo;

/// The longest name an Endpoint takes.
const NAME_MAX: usize = 32;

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

/// What an Endpoint's record says beyond its name. Its key is kept beside
/// it, by its name, on each computer that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub address: Address,
    /// The model ids it served when last asked, as it names them.
    pub models: Vec<String>,
    /// Its context window in tokens, when the operator gave one: the CLI
    /// takes an id it does not know for a 1M window.
    pub context: Option<u32>,
    /// When it was added, in milliseconds since the epoch.
    pub made_ms: i64,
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
/// id as the server names it, with no effort ladder.
pub fn rows(name: &EndpointName, models: &[String]) -> Vec<ModelInfo> {
    models
        .iter()
        .map(|model| ModelInfo {
            value: name.model(model),
            display: model.clone(),
            detail: String::new(),
            resolved: None,
            efforts: Vec::new(),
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
        assert!(rows[0].efforts.is_empty());
    }
}

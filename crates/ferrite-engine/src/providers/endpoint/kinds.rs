//! The model servers Ferrite tells apart (ADR 0058), one row each: how
//! it is told from the others by asks with no key that change nothing,
//! where it reports its context window and slots, and how it is told to
//! unload its models, or that it is not. What differs between kinds is
//! here alone.

use std::num::NonZeroU32;

use ferrite_core::endpoint::{Address, Kind};
use ferrite_core::protocol::Withheld;
use serde_json::{json, Value};

use super::{get, get_json, post, read_text, Limits};

/// One kind of server.
struct Row {
    kind: Kind,
    told: Told,
    context: Option<Read>,
    slots: Option<Read>,
    /// None: Ferrite cannot have it unload its models.
    unload: Option<Unload>,
}

/// How a kind is told from the others: a `GET` with no key.
enum Told {
    /// Its JSON answer has the string `value` at `pointer`.
    Says {
        path: &'static str,
        pointer: &'static str,
        value: &'static str,
    },
    /// Its answer carries the header `name: value`, whatever its status.
    Header {
        path: &'static str,
        name: &'static str,
        value: &'static str,
    },
    /// Its answer's body begins with `text`.
    Text { path: &'static str, text: &'static str },
    /// Its JSON answer holds a list at `pointer`, not empty, each item
    /// with `field`.
    Lists {
        path: &'static str,
        pointer: &'static str,
        field: &'static str,
    },
}

/// A count it reports: what `at` reads of its JSON answer to `GET path`.
struct Read {
    path: &'static str,
    at: fn(&Value) -> Option<&Value>,
}

/// How it unloads its models: `POST path` with `body`, once for all, or
/// once for each model `loaded` lists.
struct Unload {
    loaded: Option<Loaded>,
    path: &'static str,
    /// The body for a model it has loaded, or for all at once.
    body: fn(Option<&str>) -> Value,
}

/// What it has loaded: what `ids` reads of its JSON answer to `GET path`,
/// none when the answer is not one this kind unloads from.
struct Loaded {
    path: &'static str,
    ids: fn(&Value) -> Option<Vec<String>>,
}

/// Every kind, in the order they are told apart: PolyStrata answers
/// llama.cpp's own asks, so it is told first, by what only it says.
fn rows() -> [Row; 4] {
    [
        Row {
            kind: Kind::PolyStrata,
            told: Told::Says {
                path: "/health",
                pointer: "/service",
                value: "strata",
            },
            context: Some(Read {
                path: "/health",
                at: |health| health.get("max_context"),
            }),
            slots: Some(Read {
                path: "/props",
                at: |props| props.get("total_slots"),
            }),
            unload: Some(Unload {
                loaded: None,
                path: "/unload",
                body: |_| json!({}),
            }),
        },
        Row {
            kind: Kind::LlamaCpp,
            told: Told::Header {
                path: "/health",
                name: "server",
                value: "llama.cpp",
            },
            context: Some(Read {
                path: "/props",
                at: |props| props.pointer("/default_generation_settings/n_ctx"),
            }),
            slots: Some(Read {
                path: "/props",
                at: |props| props.get("total_slots"),
            }),
            // Only a router, serving many models, unloads one; a server of
            // one lists it with no status, or lists none, and has no unload.
            unload: Some(Unload {
                loaded: Some(Loaded {
                    path: "/models",
                    ids: |models| {
                        let listed = models.get("data")?.as_array().filter(|listed| !listed.is_empty())?;
                        let status = |model: &Value| model.pointer("/status/value").and_then(Value::as_str).map(str::to_owned);
                        let statuses = listed.iter().map(status).collect::<Option<Vec<String>>>()?;
                        let loaded = listed.iter().zip(statuses).filter(|(_, status)| status == "loaded");
                        Some(loaded.filter_map(|(model, _)| Some(model.get("id")?.as_str()?.to_owned())).collect())
                    },
                }),
                path: "/models/unload",
                body: |model| json!({ "model": model }),
            }),
        },
        Row {
            kind: Kind::Ollama,
            told: Told::Text {
                path: "/",
                text: "Ollama is running",
            },
            context: None,
            slots: None,
            unload: Some(Unload {
                loaded: Some(Loaded {
                    path: "/api/ps",
                    ids: |running| {
                        let models = running.get("models")?.as_array()?;
                        Some(models.iter().filter_map(|model| Some(model.get("name")?.as_str()?.to_owned())).collect())
                    },
                }),
                path: "/api/generate",
                body: |model| json!({ "model": model, "keep_alive": 0 }),
            }),
        },
        Row {
            kind: Kind::LmStudio,
            told: Told::Lists {
                path: "/api/v1/models",
                pointer: "/models",
                field: "key",
            },
            context: Some(Read {
                path: "/api/v1/models",
                at: |models| loaded_config(models, "context_length"),
            }),
            slots: Some(Read {
                path: "/api/v1/models",
                at: |models| loaded_config(models, "parallel"),
            }),
            // Whether it loads a model again at its next request depends
            // on a setting Ferrite cannot read.
            unload: None,
        },
    ]
}

/// `field` of the first model LM Studio has loaded.
fn loaded_config<'a>(models: &'a Value, field: &str) -> Option<&'a Value> {
    let models = models.get("models")?.as_array()?;
    let mut instances = models.iter().filter_map(|model| model.get("loaded_instances")?.as_array()).flatten();
    instances.find_map(|instance| instance.get("config")?.get(field))
}

fn row(kind: Kind) -> Row {
    rows().into_iter().find(|row| row.kind == kind).expect("every kind has a row")
}

/// Which kind the server at `address` is, told with no key: none when it
/// is none Ferrite knows.
pub(super) fn tell(address: &Address, limits: Limits) -> Option<Kind> {
    rows().into_iter().find(|row| row.told.tells(address, limits)).map(|row| row.kind)
}

impl Told {
    fn tells(&self, address: &Address, limits: Limits) -> bool {
        match *self {
            Told::Says { path, pointer, value } => get_json(address, path, None, limits)
                .is_some_and(|said| said.pointer(pointer).and_then(Value::as_str) == Some(value)),
            Told::Header { path, name, value } => get(address, path, None, limits).is_ok_and(|response| {
                response.headers().get(name).and_then(|header| header.to_str().ok()) == Some(value)
            }),
            Told::Text { path, text } => get(address, path, None, limits)
                .ok()
                .filter(|response| response.status().is_success())
                .and_then(|mut response| read_text(&mut response))
                .is_some_and(|body| body.starts_with(text)),
            Told::Lists { path, pointer, field } => get_json(address, path, None, limits).is_some_and(|said| {
                said.pointer(pointer)
                    .and_then(Value::as_array)
                    .is_some_and(|items| !items.is_empty() && items.iter().all(|item| item.get(field).is_some()))
            }),
        }
    }
}

/// The context window and slots the server at `address` reports, as its
/// `kind` reports them, asked with `key` when there is one.
pub(super) fn read(kind: Option<Kind>, address: &Address, key: Option<&Withheld>, limits: Limits) -> (Option<u32>, Option<NonZeroU32>) {
    let Some(row) = kind.map(row) else {
        return (None, None);
    };
    let count = |read: &Option<Read>| {
        let read = read.as_ref()?;
        let answer = get_json(address, read.path, key, limits)?;
        u32::try_from((read.at)(&answer)?.as_u64()?).ok().filter(|count| *count > 0)
    };
    (count(&row.context), count(&row.slots).and_then(NonZeroU32::new))
}

/// Whether the server at `address`, of `kind`, unloads its models, asked
/// with `key` when there is one: its row unloads, and it lists what it
/// has loaded as its row reads it.
pub(super) fn unloads(kind: Kind, address: &Address, key: Option<&Withheld>, limits: Limits) -> bool {
    match row(kind).unload {
        None => false,
        Some(Unload { loaded: None, .. }) => true,
        Some(Unload { loaded: Some(loaded), .. }) => loaded.read(address, key, limits).is_some(),
    }
}

impl Loaded {
    fn read(&self, address: &Address, key: Option<&Withheld>, limits: Limits) -> Option<Vec<String>> {
        (self.ids)(&get_json(address, self.path, key, limits)?)
    }
}

/// Have the server at `address`, of `kind`, unload each model it has
/// loaded, asked with `key`: why not, when any was not.
pub(super) fn unload(kind: Kind, address: &Address, key: &Withheld, limits: Limits) -> Result<(), String> {
    let unload = row(kind).unload.ok_or_else(|| format!("{kind} has no unload Ferrite can ask for"))?;
    let models: Vec<Option<String>> = match &unload.loaded {
        None => vec![None],
        Some(loaded) => {
            let ids = loaded
                .read(address, Some(key), limits)
                .ok_or_else(|| format!("it did not list what it has loaded at {}", loaded.path))?;
            ids.into_iter().map(Some).collect()
        }
    };
    for model in models {
        let response = post(address, unload.path, key, &(unload.body)(model.as_deref()), limits).map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("{} answered {}", unload.path, response.status().as_u16()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testing::{headed, routes};
    use super::super::ASKED;
    use super::*;

    /// A stand-in for each kind, answering as its makers document it, and
    /// a server none of them is.
    fn stand_in(kind: Option<Kind>) -> Address {
        let (address, _) = match kind {
            Some(Kind::PolyStrata) => routes(|path| match path {
                "/health" => (200, r#"{"status":"ok","max_context":32768,"service":"strata"}"#.into()),
                // It answers llama.cpp's asks too.
                "/props" => (200, r#"{"total_slots":1,"default_generation_settings":{"n_ctx":32768}}"#.into()),
                _ => (401, "{}".into()),
            }),
            Some(Kind::LlamaCpp) => headed("server: llama.cpp", |path| match path {
                "/health" => (503, r#"{"error":"loading"}"#.into()),
                _ => (404, "{}".into()),
            }),
            Some(Kind::Ollama) => routes(|path| match path {
                "/" => (200, "Ollama is running".into()),
                _ => (404, "{}".into()),
            }),
            Some(Kind::LmStudio) => routes(|path| match path {
                "/api/v1/models" => (200, r#"{"models":[{"key":"qwen4","loaded_instances":[]}]}"#.into()),
                _ => (404, "{}".into()),
            }),
            None => routes(|path| match path {
                "/health" => (200, r#"{"status":"ok"}"#.into()),
                "/" => (200, "<html>".into()),
                _ => (200, r#"{"models":[{"name":"qwen4"}]}"#.into()),
            }),
        };
        address
    }

    /// Each kind is told by what it says with no key; llama.cpp by its
    /// header while it still loads; PolyStrata though it answers as
    /// llama.cpp does; and a server none of them is, as none.
    #[test]
    fn each_kind_is_told_apart_with_no_key() {
        for kind in Kind::ALL.map(Some).into_iter().chain([None]) {
            assert_eq!(tell(&stand_in(kind), ASKED), kind, "{kind:?}");
        }
    }

    /// LM Studio says its context window and slots of the model it has
    /// loaded; PolyStrata its context window with no key.
    #[test]
    fn a_kind_reports_where_its_makers_say() {
        let (lm_studio, _) = routes(|_| {
            let models = r#"{"models":[{"key":"idle","loaded_instances":[]},{"key":"qwen4","loaded_instances":[{"id":"qwen4","config":{"context_length":16384,"parallel":4}}]}]}"#;
            (200, models.into())
        });
        assert_eq!(read(Some(Kind::LmStudio), &lm_studio, None, ASKED), (Some(16_384), NonZeroU32::new(4)));
        let polystrata = stand_in(Some(Kind::PolyStrata));
        assert_eq!(read(Some(Kind::PolyStrata), &polystrata, None, ASKED), (Some(32_768), NonZeroU32::new(1)));
        assert_eq!(read(Some(Kind::Ollama), &stand_in(Some(Kind::Ollama)), None, ASKED), (None, None), "Ollama says neither");
    }

    /// Each kind that unloads is asked as its makers document, with the
    /// key, once for each model it has loaded; one that cannot is never
    /// asked to.
    #[test]
    fn a_server_unloads_each_model_it_has_loaded_with_its_key() {
        let key = Withheld::new("not-a-real-key");
        let (polystrata, heard) = routes(|path| match path {
            "/unload" => (200, r#"{"status":"unloaded"}"#.into()),
            _ => (404, "{}".into()),
        });
        assert!(unloads(Kind::PolyStrata, &polystrata, None, ASKED));
        assert_eq!(unload(Kind::PolyStrata, &polystrata, &key, ASKED), Ok(()));
        let asked = heard.try_iter().last().unwrap();
        assert!(asked.starts_with("POST /unload "), "{asked}");
        let lower = asked.to_ascii_lowercase();
        assert!(lower.contains("content-type: application/json") && lower.contains("x-api-key: not-a-real-key"), "{asked}");

        let (ollama, heard) = routes(|path| match path {
            "/api/ps" => (200, r#"{"models":[{"name":"qwen4:latest"},{"name":"coder:7b"}]}"#.into()),
            "/api/generate" => (200, r#"{"done_reason":"unload"}"#.into()),
            _ => (404, "{}".into()),
        });
        assert_eq!(unload(Kind::Ollama, &ollama, &key, ASKED), Ok(()));
        let asked: Vec<String> = heard.try_iter().filter(|head| head.starts_with("POST")).collect();
        assert_eq!(asked.len(), 2, "{asked:?}");
        for (asked, model) in asked.iter().zip(["qwen4:latest", "coder:7b"]) {
            assert!(asked.starts_with("POST /api/generate "), "{asked}");
            assert_eq!(body(asked), json!({ "model": model, "keep_alive": 0 }));
        }

        let routers = |path: &str| match path {
            "/models" => (200, r#"{"data":[{"id":"qwen4","status":{"value":"loaded"}},{"id":"coder","status":{"value":"unloaded"}}]}"#.into()),
            "/models/unload" => (200, r#"{"success":true}"#.into()),
            _ => (404, "{}".into()),
        };
        let (router, heard) = headed("server: llama.cpp", routers);
        assert!(unloads(Kind::LlamaCpp, &router, Some(&key), ASKED));
        assert_eq!(unload(Kind::LlamaCpp, &router, &key, ASKED), Ok(()));
        let asked: Vec<String> = heard.try_iter().filter(|head| head.starts_with("POST")).collect();
        assert_eq!(asked.len(), 1, "only what it has loaded: {asked:?}");
        assert!(asked[0].starts_with("POST /models/unload "), "{}", asked[0]);
        assert_eq!(body(&asked[0]), json!({ "model": "qwen4" }));

        let (single, heard) = headed("server: llama.cpp", |path| match path {
            "/models" => (200, r#"{"data":[{"id":"qwen4","object":"model"}]}"#.into()),
            _ => (404, "{}".into()),
        });
        assert!(!unloads(Kind::LlamaCpp, &single, Some(&key), ASKED), "a server of one model has no unload");
        assert!(unload(Kind::LlamaCpp, &single, &key, ASKED).is_err());
        let lm_studio = stand_in(Some(Kind::LmStudio));
        assert!(!unloads(Kind::LmStudio, &lm_studio, Some(&key), ASKED));
        assert!(unload(Kind::LmStudio, &lm_studio, &key, ASKED).is_err());
        assert!(heard.try_iter().all(|head| !head.starts_with("POST")), "nothing asked of either to unload");
    }

    /// The JSON body of a request `heard` hands back.
    fn body(heard: &str) -> Value {
        serde_json::from_str(heard.split("\r\n\r\n").nth(1).unwrap_or_default()).unwrap()
    }

    /// An empty list tells nothing: a llama.cpp that lists no model has no
    /// unload, and a server that lists none where LM Studio lists its own
    /// is no LM Studio.
    #[test]
    fn an_empty_list_tells_nothing() {
        let (none_listed, _) = headed("server: llama.cpp", |path| match path {
            "/models" => (200, r#"{"data":[]}"#.into()),
            _ => (404, "{}".into()),
        });
        assert!(!unloads(Kind::LlamaCpp, &none_listed, None, ASKED));
        let (locked, _) = routes(|path| match path {
            "/api/v1/models" => (200, r#"{"models":[]}"#.into()),
            _ => (401, "{}".into()),
        });
        assert_eq!(tell(&locked, ASKED), None);
    }

    /// A refused unload says how.
    #[test]
    fn an_unload_refused_says_how() {
        let (busy, _) = routes(|path| match path {
            "/unload" => (409, r#"{"status":"busy"}"#.into()),
            _ => (404, "{}".into()),
        });
        assert_eq!(unload(Kind::PolyStrata, &busy, &Withheld::new("none"), ASKED), Err("/unload answered 409".into()));
    }
}

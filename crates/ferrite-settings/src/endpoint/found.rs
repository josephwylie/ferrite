//! The model servers found on the operator's computers (ADR 0058), as the
//! Add sheet lists them: each named as it will be added, beside the
//! computer it was found on, with what it said of itself and what its row
//! offers.

use std::io;
use std::rc::Rc;
use std::sync::mpsc::Receiver;

use ferrite_core::endpoint::{Address, EndpointName, Found, NAME_MAX};
use ferrite_core::MachineId;
use gpui::{App, SharedString};

/// Ask every computer that keeps servers what it finds, answered later:
/// each server with the computer it was found on, this computer's first.
pub type Find = Rc<dyn Fn(&mut App) -> io::Result<Receiver<Vec<(MachineId, Found)>>>>;

/// What the Add sheet finds servers with, and what the set holds already.
pub struct Finder {
    pub find: Find,
    /// Each computer by the name the operator knows it by.
    pub machines: Vec<(MachineId, SharedString)>,
    /// Each server held: its name, its home while the window reaches it,
    /// and its address.
    pub held: Vec<(EndpointName, Option<MachineId>, Address)>,
}

/// A server found, as its row offers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Row {
    pub machine: MachineId,
    pub found: Found,
    /// The name it is added as, or the one it is held as.
    pub name: EndpointName,
    /// The computer it was found on, by name.
    pub computer: SharedString,
    pub offer: Offer,
}

/// What a found server's row offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Offer {
    /// One press adds it where it was found.
    Add,
    /// Held already: the same home and address.
    Added,
    /// It answers only with a key, which the typed form takes.
    NeedsKey,
}

impl Row {
    /// `qwen4 · box`.
    pub fn title(&self) -> String {
        format!("{} · {}", self.name, self.computer)
    }

    /// What it said of itself, each part only when it said it: its kind,
    /// then the context window and slots of its one model, or how many it
    /// serves (`PolyStrata · 131,072 tokens · 1 slot`, `Ollama · 3 models`).
    pub fn detail(&self) -> String {
        let Found {
            kind,
            models,
            context,
            slots,
            ..
        } = &self.found;
        let mut parts: Vec<String> = kind.iter().map(ToString::to_string).collect();
        match models.len() {
            0 | 1 => {
                parts.extend(context.map(|context| crate::accounts::tokens(context).to_string()));
                parts.extend(slots.map(|slots| match slots.get() {
                    1 => "1 slot".to_string(),
                    slots => format!("{slots} slots"),
                }));
            }
            count => parts.push(format!("{count} models")),
        }
        parts.join(" \u{b7} ")
    }
}

/// Each server `found`, in order, named as it would be added, or as it is
/// held when its home and address are one held already. A name is its one
/// model's id up to its first `-`, `_`, `:` or `/`, else its kind's, else
/// `server`; one held or given to a row above it takes the computer's name
/// after it, then `-2`, `-3`.
pub(super) fn rows(found: Vec<(MachineId, Found)>, finder: &Finder) -> Vec<Row> {
    let mut taken: Vec<EndpointName> = finder.held.iter().map(|(name, ..)| name.clone()).collect();
    found
        .into_iter()
        .map(|(machine, found)| {
            let computer = finder
                .machines
                .iter()
                .find(|(each, _)| *each == machine)
                .map_or_else(|| SharedString::from("another computer"), |(_, name)| name.clone());
            let held = finder
                .held
                .iter()
                .find(|(_, home, address)| *home == Some(machine) && *address == found.address);
            let (name, offer) = match held {
                Some((name, ..)) => (name.clone(), Offer::Added),
                None => {
                    let name = named(&stem(&found), &computer, &taken);
                    taken.push(name.clone());
                    (name, if found.keyed { Offer::NeedsKey } else { Offer::Add })
                }
            };
            Row {
                machine,
                found,
                name,
                computer,
                offer,
            }
        })
        .collect()
}

/// What a server found is called before anything is taken: its one
/// model's id up to its first `-`, `_`, `:` or `/`, else its kind's wire
/// name, else `server`.
fn stem(found: &Found) -> EndpointName {
    let model = match found.models.as_slice() {
        [model] => model.split(['-', '_', ':', '/']).next().and_then(|stem| EndpointName::slug(stem).ok()),
        _ => None,
    };
    model
        .or_else(|| found.kind.and_then(|kind| EndpointName::slug(kind.as_str()).ok()))
        .unwrap_or_else(|| EndpointName::parse("server").expect("a name"))
}

/// The first of `stem`, `stem-computer`, `stem-computer-2`, … that is not
/// `taken`, each cut to a name's length before its number.
fn named(stem: &EndpointName, computer: &str, taken: &[EndpointName]) -> EndpointName {
    let own = EndpointName::slug(&format!("{stem}-{computer}")).unwrap_or_else(|_| stem.clone());
    let fit = |base: &EndpointName, suffix: String| {
        let base = base.as_str();
        let cut = base[..base.len().min(NAME_MAX - suffix.len())].trim_end_matches('-');
        EndpointName::parse(&format!("{cut}{suffix}")).ok()
    };
    [stem.clone(), own.clone()]
        .into_iter()
        .chain((2..).filter_map(|count| fit(&own, format!("-{count}"))))
        .find(|name| !taken.contains(name))
        .expect("a number no name takes")
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use ferrite_core::endpoint::Kind;

    use super::*;

    fn found(port: u16, kind: Option<Kind>, models: &[&str]) -> Found {
        Found {
            address: Address::parse(&format!("http://127.0.0.1:{port}")).unwrap(),
            kind,
            models: models.iter().map(|model| model.to_string()).collect(),
            context: None,
            slots: None,
            keyed: false,
            unloads: false,
        }
    }

    fn name(name: &str) -> EndpointName {
        EndpointName::parse(name).unwrap()
    }

    /// A server is named by its one model, else by its kind, else
    /// `server`; a name held, or given above it, takes the computer's
    /// name, then a number, never past a name's length.
    #[test]
    fn a_found_server_is_named_by_what_it_serves_and_never_twice() {
        let (here, there) = (MachineId::mint(), MachineId::mint());
        let finder = Finder {
            find: Rc::new(|_| Err(io::Error::other("unused"))),
            machines: vec![(here, "devbox".into()), (there, "A Very Long Workstation Name".into())],
            held: vec![(name("qwen4"), Some(there), Address::parse("http://127.0.0.1:9000").unwrap())],
        };
        let listed = rows(
            vec![
                (here, found(8080, Some(Kind::LlamaCpp), &["Qwen4-35B-A3B"])),
                (here, found(8081, Some(Kind::LlamaCpp), &["qwen4:latest"])),
                (here, found(11434, Some(Kind::Ollama), &["qwen4:latest", "coder"])),
                (here, found(1234, Some(Kind::LmStudio), &["/models/x.gguf"])),
                (here, found(9001, None, &[])),
                (there, found(9002, None, &["qwen4/instruct"])),
                (there, found(9003, None, &["qwen4"])),
                (there, found(9000, None, &["qwen4"])),
            ],
            &finder,
        );
        let names: Vec<&str> = listed.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "qwen4-devbox",
                "qwen4-devbox-2",
                "ollama",
                "lm-studio",
                "server",
                "qwen4-a-very-long-workstation-na",
                "qwen4-a-very-long-workstation-2",
                "qwen4",
            ]
        );
        assert!(names.iter().all(|name| name.len() <= NAME_MAX));
        assert_eq!(listed[7].offer, Offer::Added, "the same home and address");
        assert_eq!(listed[0].title(), "qwen4-devbox \u{b7} devbox");
    }

    /// A row says what is known: its kind, then one model's context window
    /// and slots, or how many models; a server that needs a key offers it.
    #[test]
    fn a_found_server_says_what_it_said_of_itself() {
        let here = MachineId::mint();
        let finder = Finder {
            find: Rc::new(|_| Err(io::Error::other("unused"))),
            machines: vec![(here, "devbox".into())],
            held: Vec::new(),
        };
        let one = Found {
            context: Some(131_072),
            slots: NonZeroU32::new(1),
            ..found(8080, Some(Kind::PolyStrata), &["qwen4"])
        };
        let keyed = Found {
            keyed: true,
            slots: NonZeroU32::new(4),
            ..found(8095, Some(Kind::PolyStrata), &[])
        };
        let listed = rows(
            vec![
                (here, one),
                (here, found(11434, Some(Kind::Ollama), &["a", "b", "c"])),
                (here, keyed),
                (here, found(9000, None, &["coder"])),
            ],
            &finder,
        );
        let details: Vec<String> = listed.iter().map(Row::detail).collect();
        assert_eq!(details, ["PolyStrata \u{b7} 131,072 tokens \u{b7} 1 slot", "Ollama \u{b7} 3 models", "PolyStrata \u{b7} 4 slots", ""]);
        assert_eq!(listed.iter().map(|row| row.offer).collect::<Vec<_>>(), [Offer::Add, Offer::Add, Offer::NeedsKey, Offer::Add]);
    }
}

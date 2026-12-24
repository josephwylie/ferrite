//! `queue.json`, where the prompts no agent had read were kept before they
//! were in the log (schema 21). Read once, by the upgrade that moves them
//! there.

use super::lanes::read_file;
use ferrite_core::prompt_queue::mint_prompt_id;
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::{Handed, Record};
use indexmap::IndexMap;
use serde::Deserialize;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Default, Deserialize)]
struct QueueFile {
    /// Handed to the provider, by id.
    pending: IndexMap<String, String>,
    #[serde(default)]
    after_turn: Vec<Held>,
    #[serde(default)]
    awaiting: Vec<Held>,
    /// For the Composer, each ahead of its draft or not.
    #[serde(default)]
    recovered: Vec<(String, bool)>,
}

#[derive(Deserialize)]
struct Held {
    id: String,
    text: String,
}

pub(super) fn path(log: &Path) -> PathBuf {
    log.with_file_name("queue.json")
}

/// What the file beside `log`, of a Thread on `provider`, holds, as the log
/// says it, the first to go first.
pub(super) fn read(log: &Path, provider: Provider) -> io::Result<Vec<Record>> {
    let Some(bytes) = read_file(&path(log))? else {
        return Ok(Vec::new());
    };
    let file: QueueFile = serde_json::from_slice(&bytes)?;
    let back = file.recovered.into_iter().map(|(text, _)| (mint_prompt_id(), text));
    let held = file.awaiting.into_iter().chain(file.after_turn).map(|held| (held.id, held.text));
    // The file does not name the conversation.
    let to = |id: &String| file.pending.contains_key(id).then_some(Handed { provider, session: None });
    // One being handed over was among both.
    let prompts: IndexMap<String, String> = back.chain(file.pending.clone()).chain(held).collect();
    Ok(prompts
        .into_iter()
        .map(|(id, text)| Record::PromptHeld { to: to(&id), id, text, replaces: Vec::new() })
        .collect())
}

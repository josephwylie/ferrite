//! Last usable provider catalogs, remembered across Sessions and launches.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store::{Documents, Store};
use ferrite_core::provider::Provider;
use ferrite_core::ModelInfo;

/// What a `Snapshot` holds. A catalog of another one is not read.
const SCHEMA: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Snapshot {
    schema: u32,
    models: Vec<ModelInfo>,
}

pub(crate) struct ModelCache {
    documents: Documents,
    dir: PathBuf,
    claude: Vec<ModelInfo>,
    codex: Vec<ModelInfo>,
    grok: Vec<ModelInfo>,
    gemini: Vec<ModelInfo>,
}

impl ModelCache {
    /// Missing, corrupt, or newer-schema caches leave that provider on
    /// its bundled fallback. Loading never writes or creates a Session.
    pub(crate) fn load(store: &Store) -> Self {
        let documents = store.documents().clone();
        let dir = store.dir().join("model-catalogs");
        Self {
            claude: read(&documents, &dir.join("claude.json")),
            codex: read(&documents, &dir.join("codex.json")),
            grok: read(&documents, &dir.join("grok.json")),
            gemini: read(&documents, &dir.join("gemini.json")),
            dir,
            documents,
        }
    }

    pub(crate) fn get(&self, provider: Provider) -> &[ModelInfo] {
        match provider {
            Provider::Claude => &self.claude,
            Provider::Codex => &self.codex,
            Provider::Grok => &self.grok,
            Provider::Gemini => &self.gemini,
        }
    }

    /// A complete announcement replaces the previous catalog, so removed
    /// models stay removed. Empty or malformed announcements preserve the
    /// last usable menu. Disk failure must not discard the live answer.
    pub(crate) fn remember(&mut self, provider: Provider, models: &[ModelInfo]) -> bool {
        let Some(models) = usable(models) else {
            return false;
        };
        let (known, name) = match provider {
            Provider::Claude => (&mut self.claude, "claude.json"),
            Provider::Codex => (&mut self.codex, "codex.json"),
            Provider::Grok => (&mut self.grok, "grok.json"),
            Provider::Gemini => (&mut self.gemini, "gemini.json"),
        };
        if *known == models {
            return false;
        }
        *known = models;
        let snapshot = Snapshot {
            schema: SCHEMA,
            models: known.clone(),
        };
        self.documents.derive(self.dir.join(name), &snapshot);
        true
    }
}

fn usable(models: &[ModelInfo]) -> Option<Vec<ModelInfo>> {
    if models.is_empty()
        || models
            .iter()
            .any(|model| model.value.trim().is_empty() || model.display.trim().is_empty())
    {
        return None;
    }
    let mut rows: Vec<ModelInfo> = Vec::new();
    for model in models {
        if !rows.iter().any(|known| known.value == model.value) {
            rows.push(model.clone());
        }
    }
    Some(rows)
}

fn read(documents: &Documents, path: &Path) -> Vec<ModelInfo> {
    documents
        .read(path)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Snapshot>(&bytes).ok())
        .filter(|snapshot| snapshot.schema == SCHEMA)
        .and_then(|snapshot| usable(&snapshot.models))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn load(dir: &Path) -> ModelCache {
        ModelCache::load(&Store::open(dir).unwrap())
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferrite-model-cache-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_corrupt_provider_cache_does_not_hide_the_other_provider() {
        let dir = scratch("corrupt");
        let mut cache = load(&dir);
        let claude = vec![ModelInfo::bare("future-claude")];
        let codex = vec![ModelInfo::bare("future-codex")];
        cache.remember(Provider::Claude, &claude);
        cache.remember(Provider::Codex, &codex);
        load(&dir);
        let path = dir.join("model-catalogs/claude.json");
        for bad in ["truncated", r#"{"schema":99,"models":[]}"#] {
            fs::write(&path, bad).unwrap();
            let loaded = load(&dir);
            assert!(loaded.get(Provider::Claude).is_empty());
            assert_eq!(loaded.get(Provider::Codex), codex);
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                bad,
                "loading never overwrites"
            );
        }
    }

    #[test]
    fn a_write_failure_keeps_the_announced_models_usable_in_memory() {
        let dir = scratch("write-failure");
        fs::write(dir.join("model-catalogs"), "not a directory").unwrap();
        let mut cache = load(&dir);
        let models = vec![ModelInfo::bare("future-claude")];
        assert!(cache.remember(Provider::Claude, &models));
        assert_eq!(cache.get(Provider::Claude), models);
        assert!(!cache.remember(Provider::Claude, &[]));
        assert_eq!(cache.get(Provider::Claude), models);
    }
}

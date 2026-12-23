//! The agent backend a Thread runs on (CONTEXT.md: Provider), as its log
//! records it and the protocol names it.

use serde::{Deserialize, Serialize};

/// Which agent backend serves this Thread — persisted so a restart knows
/// which provider to revive the Thread on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Codex,
    Grok,
    Gemini,
}

impl Provider {
    /// Every provider, in the order surfaces list them.
    pub const ALL: [Provider; 4] = [Provider::Claude, Provider::Codex, Provider::Grok, Provider::Gemini];

    /// Its CLI's own name, as an installer or a sign-in on its machine
    /// says it.
    pub fn cli_name(self) -> &'static str {
        match self {
            Provider::Claude => "Claude Code",
            Provider::Codex => "Codex",
            Provider::Grok => "Grok",
            Provider::Gemini => "Antigravity",
        }
    }
}

impl std::fmt::Display for Provider {
    /// The provider's name as a Notice says it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Provider::Claude => "Claude",
            Provider::Codex => "Codex",
            Provider::Grok => "Grok",
            Provider::Gemini => "Gemini",
        })
    }
}

/// A provider and the model to serve it with — what the #25 picker picks,
/// whole. `None` is the provider's own default, which is also what every
/// Thread starts on.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProviderChoice {
    pub provider: Provider,
    pub model: Option<String>,
}

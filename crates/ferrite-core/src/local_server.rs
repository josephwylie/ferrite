//! A server a Thread's agent has listening on its computer, as the
//! Overview lists it (ADR 0039).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalServer {
    pub port: u16,
    /// The name of the process that listens, empty when it is not known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub process: String,
}

impl LocalServer {
    /// Where that computer's browser reaches it.
    pub fn url(&self) -> String {
        format!("http://localhost:{}", self.port)
    }
}

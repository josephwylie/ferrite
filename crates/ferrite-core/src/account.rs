//! Whose credential a Session runs on (ADR 0055): an account Ferrite holds
//! a credential for, or the Machine's own CLI sign-in. An account's usage
//! windows, warnings and turns are its own, whichever Thread drew on them.

use serde::{Deserialize, Serialize};

/// Ferrite's own id for an account it holds a credential for: the same on
/// every Machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountId(String);

impl AccountId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whose credential a Session runs on. Every Session before Ferrite held
/// accounts ran on `Cli`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(from = "Kind", into = "Kind")]
pub enum Account {
    /// The Machine's own CLI sign-in, whoever that is.
    #[default]
    Cli,
    /// An account Ferrite holds a credential for.
    Held(AccountId),
}

/// How an account is written, on disk and in a log line:
/// `{"kind":"cli"}` or `{"kind":"held","id":"…"}`.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Kind {
    Cli,
    Held { id: AccountId },
}

impl From<Kind> for Account {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Cli => Self::Cli,
            Kind::Held { id } => Self::Held(id),
        }
    }
}

impl From<Account> for Kind {
    fn from(account: Account) -> Self {
        match account {
            Account::Cli => Self::Cli,
            Account::Held(id) => Self::Held { id },
        }
    }
}

/// Who an account is, as its CLI reports it. Either may be missing: only
/// Claude's Session names its account (ADR 0055).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountLabel {
    /// The email or account name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The plan, as the provider names it (`Max`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_is_written_by_its_kind() {
        let held = Account::Held(AccountId::new("a1"));
        for (account, line) in [
            (Account::Cli, r#"{"kind":"cli"}"#),
            (held, r#"{"kind":"held","id":"a1"}"#),
        ] {
            assert_eq!(serde_json::to_string(&account).unwrap(), line);
            assert_eq!(serde_json::from_str::<Account>(line).unwrap(), account);
        }
    }
}

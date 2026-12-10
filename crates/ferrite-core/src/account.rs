//! Whose credential a Session runs on (ADR 0055): an account Ferrite holds
//! a credential for, or the Machine's own CLI sign-in. An account's usage
//! windows, warnings and turns are its own, whichever Thread drew on them.

use serde::{Deserialize, Serialize};

use crate::provider::Provider;

/// Ferrite's own id for an account it holds a credential for: the same on
/// every Machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema)]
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

/// Each provider's active account on one Machine (ADR 0055): what a
/// Thread that pins none runs on. A provider it does not name is on `Cli`.
/// Its Server keeps it, and no setup sync moves it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ActiveAccounts(Vec<Active>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Active {
    provider: Provider,
    account: Account,
}

impl ActiveAccounts {
    /// `provider`'s active account.
    pub fn of(&self, provider: Provider) -> Account {
        self.0
            .iter()
            .find(|active| active.provider == provider)
            .map_or(Account::Cli, |active| active.account.clone())
    }

    /// Make `account` `provider`'s active one: whether that changed it.
    pub fn set(&mut self, provider: Provider, account: Account) -> bool {
        if self.of(provider) == account {
            return false;
        }
        self.0.retain(|active| active.provider != provider);
        if account != Account::Cli {
            self.0.push(Active { provider, account });
        }
        true
    }

    /// Each provider whose active account is not `Cli`, with it.
    pub fn iter(&self) -> impl Iterator<Item = (Provider, &Account)> {
        self.0.iter().map(|active| (active.provider, &active.account))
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

    /// A provider not set is on `Cli`, and setting `Cli` forgets it.
    #[test]
    fn a_provider_follows_its_cli_until_another_account_is_active() {
        let work = Account::Held(AccountId::new("work"));
        let mut active = ActiveAccounts::default();
        assert_eq!(active.of(Provider::Claude), Account::Cli);
        assert!(active.set(Provider::Claude, work.clone()));
        assert!(!active.set(Provider::Claude, work.clone()), "the same again changes nothing");
        assert_eq!((active.of(Provider::Claude), active.of(Provider::Codex)), (work, Account::Cli));
        assert!(active.set(Provider::Claude, Account::Cli));
        assert_eq!(active, ActiveAccounts::default());
    }
}

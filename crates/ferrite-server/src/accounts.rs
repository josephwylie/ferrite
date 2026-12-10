//! The accounts this machine holds a credential for (ADR 0055), each
//! provider's active account here, and a window's `accounts`
//! (`Op::Accounts`), a step at a time.
//!
//! A held account is a record and a token. The records are kept in
//! `<settings>/accounts/accounts.json`. Each token is kept in the system's
//! credential store, under `app.ferrite.accounts` and the account's id; a
//! machine with no store it can write (a headless Linux `ferrited`) keeps
//! it in a private file beside the records, as a remote link's own files
//! are kept. The active accounts are kept with the records: this machine's
//! own, which no setup sync moves. No log line, error or `Debug` holds a token, and only the
//! window's protocol carries one: `take` answers it as `Withheld`.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ferrite_core::account::{Account, AccountId, AccountLabel, ActiveAccounts};
use ferrite_core::machine::remote::{random_secret, write_private};
use ferrite_core::protocol::{
    AccountsStep, Done, ErrorCode, ServerMessage, WireActiveAccount, WireError, WireHeldAccount, WireHeldStatus,
    Withheld,
};
use ferrite_core::provider::Provider;
use ferrite_engine::connection::Heard;
use ferrite_engine::providers::sign_in::{Finished, SignIn};
use ferrite_engine::spawner::Credentials;
use serde::{Deserialize, Serialize};

use super::{failed, ClientId, Server};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How long a setup token works: one year, as `claude setup-token` says
/// on its page and Anthropic's docs say of it. The token itself does not
/// say, so its expiry is reckoned from when it was made.
const LIFETIME_MS: i64 = 365 * DAY_MS;
/// The days before its expiry an account is warned of, each once, the
/// first also when its status reads `expiring`.
const WARNINGS: [u16; 2] = [14, 3];
/// The system credential store's service for the tokens.
const SERVICE: &str = "app.ferrite.accounts";

/// One held account, as its record keeps it: everything but its token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Record {
    id: AccountId,
    provider: Provider,
    #[serde(default)]
    label: AccountLabel,
    /// When its token was made, in milliseconds since the epoch.
    made_ms: i64,
    /// The expiry warnings given, by their days: a restart repeats none.
    #[serde(default)]
    warned: BTreeSet<u16>,
}

impl Record {
    fn expires_ms(&self) -> i64 {
        self.made_ms + LIFETIME_MS
    }

    fn wire(&self, now_ms: i64) -> WireHeldAccount {
        let left = self.expires_ms() - now_ms;
        let status = if left <= 0 {
            WireHeldStatus::Expired
        } else if left <= i64::from(WARNINGS[0]) * DAY_MS {
            WireHeldStatus::Expiring
        } else {
            WireHeldStatus::Active
        };
        WireHeldAccount {
            id: self.id.clone(),
            provider: self.provider,
            label: self.label.clone(),
            made_ms: self.made_ms,
            expires_ms: self.expires_ms(),
            status,
        }
    }

    /// What the account is called in a sentence: its name, else its id.
    fn called(&self) -> &str {
        self.label.name.as_deref().unwrap_or(self.id.as_str())
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Records {
    #[serde(default)]
    accounts: Vec<Record>,
    /// Each provider's active account here; a file before it has none,
    /// and every provider is on its CLI's sign-in.
    #[serde(default)]
    active: ActiveAccounts,
}

/// Where a token is kept.
pub(crate) enum Vault {
    /// The system's credential store, else a private file where the
    /// machine has none it can write.
    System,
    /// A private file alone: a test's machine, which must leave the
    /// operator's credential store alone.
    Files,
}

/// The accounts this machine holds. The Server owns them; its Sessions'
/// spawner reads their tokens (`Credentials`).
pub(crate) struct Accounts {
    /// `<settings>/accounts`.
    dir: PathBuf,
    vault: Vault,
    /// What this machine is called, for a start that fails here.
    machine: String,
    records: Mutex<Vec<Record>>,
    /// Locked after `records`, when both are.
    active: Mutex<ActiveAccounts>,
}

impl Accounts {
    pub(crate) fn open(settings: &Path, vault: Vault) -> Self {
        let dir = settings.join("accounts");
        let records = match std::fs::read(dir.join("accounts.json")) {
            Ok(bytes) => serde_json::from_slice::<Records>(&bytes).unwrap_or_else(|error| {
                ferrite_core::log!("server: the held accounts could not be read: {error}");
                Records::default()
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Records::default(),
            Err(error) => {
                ferrite_core::log!("server: the held accounts could not be read: {error}");
                Records::default()
            }
        };
        Self {
            dir,
            vault,
            machine: super::delegates::this_computer(),
            records: Mutex::new(records.accounts),
            active: Mutex::new(records.active),
        }
    }

    fn records(&self) -> MutexGuard<'_, Vec<Record>> {
        self.records.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn active_mut(&self) -> MutexGuard<'_, ActiveAccounts> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Each provider's active account here.
    pub(super) fn active(&self) -> ActiveAccounts {
        self.active_mut().clone()
    }

    fn save(&self, records: &[Record]) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(&Records {
            accounts: records.to_vec(),
            active: self.active(),
        })?;
        write_private(&self.dir.join("accounts.json"), &bytes)
    }

    /// Make `account` `provider`'s active one here: whether it was not
    /// already. A held account this machine lacks, or another provider's,
    /// is refused in words that name it and the machine.
    fn activate(&self, provider: Provider, account: Account) -> Result<bool, String> {
        let records = self.records();
        if let Account::Held(id) = &account {
            match records.iter().find(|record| record.id == *id) {
                None => return Err(format!("{} does not hold the account {}", self.machine, id.as_str())),
                Some(record) if record.provider != provider => {
                    return Err(format!("{} is a {} account, not a {provider} one", record.called(), record.provider))
                }
                Some(_) => {}
            }
        }
        let changed = self.active_mut().set(provider, account);
        if changed {
            self.save(&records).map_err(|error| error.to_string())?;
        }
        Ok(changed)
    }

    pub(super) fn list(&self, now_ms: i64) -> Vec<WireHeldAccount> {
        self.records().iter().map(|record| record.wire(now_ms)).collect()
    }

    /// Keep `token` as `record`'s account: the same id again replaces it.
    /// A token made at another time is a renewal, warned of afresh.
    fn put(&self, mut record: Record, token: &Withheld) -> io::Result<WireHeldAccount> {
        if !well_formed(&record.id) {
            return Err(io::Error::other(format!("{:?} is no account id", record.id.as_str())));
        }
        self.keep(&record.id, token)?;
        let mut records = self.records();
        if let Some(held) = records.iter().position(|held| held.id == record.id) {
            let held = records.remove(held);
            if held.made_ms == record.made_ms {
                record.warned = held.warned;
            }
        }
        let wire = record.wire(record.made_ms);
        records.push(record);
        self.save(&records)?;
        Ok(wire)
    }

    fn take(&self, id: &AccountId) -> Result<Withheld, String> {
        let records = self.records();
        let record = records
            .iter()
            .find(|record| record.id == *id)
            .ok_or_else(|| format!("{} does not hold the account {}", self.machine, id.as_str()))?;
        self.read(id).ok_or_else(|| {
            format!(
                "The token of {} on {} could not be read. Unlock its credential store, or put the account there again.",
                record.called(),
                self.machine
            )
        })
    }

    /// Forget `id` here: whether it was held. Was it its provider's
    /// active account here, the CLI's sign-in is from now on.
    fn remove(&self, id: &AccountId) -> io::Result<bool> {
        let mut records = self.records();
        let Some(at) = records.iter().position(|record| record.id == *id) else {
            return Ok(false);
        };
        let provider = records.remove(at).provider;
        let held = Account::Held(id.clone());
        let mut active = self.active_mut();
        if active.of(provider) == held {
            active.set(provider, Account::Cli);
        }
        drop(active);
        self.save(&records)?;
        self.forget(id);
        Ok(true)
    }

    /// The expiry warnings due at `now_ms`, each given once: the nearest
    /// threshold crossed, the further ones it passed with it kept as given.
    fn due(&self, now_ms: i64) -> Vec<ServerMessage> {
        let mut records = self.records();
        let mut due = Vec::new();
        for record in records.iter_mut() {
            let left = record.expires_ms() - now_ms;
            if left <= 0 {
                continue;
            }
            let crossed: Vec<u16> = WARNINGS
                .into_iter()
                .filter(|days| left <= i64::from(*days) * DAY_MS)
                .collect();
            let Some(&days) = crossed.iter().min() else {
                continue;
            };
            if record.warned.contains(&days) {
                continue;
            }
            record.warned.extend(crossed);
            due.push(ServerMessage::AccountExpiring {
                id: record.id.clone(),
                provider: record.provider,
                name: record.label.name.clone(),
                expires_ms: record.expires_ms(),
                days,
            });
        }
        if !due.is_empty() {
            if let Err(error) = self.save(&records) {
                ferrite_core::log!("server: the held accounts could not be written: {error}");
            }
        }
        due
    }

    fn token_path(&self, id: &AccountId) -> PathBuf {
        self.dir.join(format!("{}.token", id.as_str()))
    }

    fn keep(&self, id: &AccountId, token: &Withheld) -> io::Result<()> {
        if matches!(self.vault, Vault::System) {
            let kept = keyring::Entry::new(SERVICE, id.as_str()).and_then(|entry| entry.set_password(token.reveal()));
            if kept.is_ok() {
                let _ = std::fs::remove_file(self.token_path(id));
                return Ok(());
            }
        }
        write_private(&self.token_path(id), token.reveal().as_bytes())
            .map_err(|error| io::Error::new(error.kind(), "the token could not be kept on this machine"))
    }

    fn read(&self, id: &AccountId) -> Option<Withheld> {
        if matches!(self.vault, Vault::System) {
            let read = keyring::Entry::new(SERVICE, id.as_str()).and_then(|entry| entry.get_password());
            if let Ok(token) = read {
                return Some(Withheld::new(token));
            }
        }
        let token = std::fs::read_to_string(self.token_path(id)).ok()?;
        Some(Withheld::new(token.trim()))
    }

    fn forget(&self, id: &AccountId) {
        if matches!(self.vault, Vault::System) {
            let _ = keyring::Entry::new(SERVICE, id.as_str()).and_then(|entry| entry.delete_credential());
        }
        let _ = std::fs::remove_file(self.token_path(id));
    }
}

impl Accounts {
    /// Why nothing starts here on the account `id`, when this machine
    /// does not hold it: in words that name it and the machine.
    pub(super) fn lacks(&self, id: &AccountId) -> Option<String> {
        let held = self.records().iter().any(|record| record.id == *id);
        (!held).then(|| {
            format!(
                "This Thread runs on the Claude account {}, which {} does not hold, so it did not start: it never runs on another account in its place.",
                id.as_str(),
                self.machine
            )
        })
    }
}

impl Credentials for Accounts {
    fn token(&self, id: &AccountId) -> Result<Withheld, String> {
        match self.lacks(id) {
            Some(refusal) => Err(refusal),
            None => self.take(id),
        }
    }
}

/// An id a file may be named for: letters, digits, `-` and `_`.
fn well_formed(id: &AccountId) -> bool {
    let id = id.as_str();
    (1..=64).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// An account being added for a window: `claude setup-token` running
/// here. Dropped, it stops the CLI.
pub(super) struct Adding {
    pub(super) client: ClientId,
    sign_in: SignIn,
}

impl Server {
    pub(super) fn accounts(&mut self, client: ClientId, request: u64, step: &AccountsStep) {
        let answer = {
            let heard = self.heard.clone();
            move |answer| {
                let _ = heard.send(Heard::Answered(client, request, answer));
            }
        };
        let replied = match step {
            AccountsStep::List => {
                let (accounts, active) = self.held_now();
                Ok(Some(Done::HeldAccounts { accounts, active }))
            }
            AccountsStep::Start => {
                self.adding = None;
                let sign_in = SignIn::token(Arc::clone(&self.clis), move |page| {
                    answer(
                        page.map(|page| {
                            Some(Done::SignInPage {
                                provider: Provider::Claude,
                                url: page.url,
                                user_code: page.user_code,
                                paste: page.paste,
                            })
                        })
                        .map_err(failed),
                    )
                });
                self.adding = Some(Adding { client, sign_in });
                return;
            }
            AccountsStep::Finish { code } => match self.adding.as_ref().filter(|adding| adding.client == client) {
                Some(adding) => {
                    let held = Arc::clone(&self.held);
                    let clock = Arc::clone(&self.clock);
                    adding.sign_in.finish(Some(code.clone()), move |finished| {
                        answer(match finished {
                            Ok(Finished::Token(token)) => {
                                let record = Record {
                                    id: AccountId::new(format!("claude-{}", random_secret(6))),
                                    provider: Provider::Claude,
                                    label: AccountLabel::default(),
                                    made_ms: clock(),
                                    warned: BTreeSet::new(),
                                };
                                held.put(record, &token)
                                    .map(|account| Some(Done::AccountAdded { account }))
                                    .map_err(|error| failed(error.to_string()))
                            }
                            Ok(Finished::Refused(said)) => Ok(Some(Done::CodeRefused {
                                provider: Provider::Claude,
                                said,
                            })),
                            Ok(Finished::SignedIn) => Err(failed("claude signed in, and made no token")),
                            Err(error) => Err(failed(error)),
                        })
                    });
                    return;
                }
                None => Err(failed("No account is being added there")),
            },
            AccountsStep::Cancel => {
                let changed = self.adding.as_ref().is_some_and(|adding| adding.client == client);
                if changed {
                    self.adding = None;
                }
                Ok(Some(Done::Changed { changed }))
            }
            AccountsStep::Take { id } => self
                .held
                .take(id)
                .map(|token| Some(Done::AccountToken { id: id.clone(), token }))
                .map_err(failed),
            AccountsStep::Put {
                id,
                provider,
                label,
                made_ms,
                token,
            } => {
                let record = Record {
                    id: id.clone(),
                    provider: *provider,
                    label: label.clone(),
                    made_ms: *made_ms,
                    warned: BTreeSet::new(),
                };
                let put = self.held.put(record, token);
                if put.is_ok() {
                    self.tell_held_accounts();
                }
                put.map(|_| Some(Done::Changed { changed: true }))
                    .map_err(|error| failed(error.to_string()))
            }
            AccountsStep::Remove { id } => {
                let removed = self.held.remove(id);
                if let Ok(true) = removed {
                    self.engine.end_account_sessions(&Account::Held(id.clone()));
                    self.engine.set_active_accounts(self.held.active());
                    self.tell_held_accounts();
                }
                removed
                    .map(|changed| Some(Done::Changed { changed }))
                    .map_err(|error| failed(error.to_string()))
            }
            AccountsStep::Activate { provider, account } => match Account::try_from(account) {
                Ok(account) => {
                    let activated = self.held.activate(*provider, account);
                    if let Ok(true) = activated {
                        self.engine.set_active_accounts(self.held.active());
                        self.tell_held_accounts();
                    }
                    activated
                        .map(|changed| Some(Done::Changed { changed }))
                        .map_err(failed)
                }
                Err(_) => Err(WireError {
                    code: ErrorCode::Unsupported,
                    message: "this server does not know that kind of account".into(),
                }),
            },
            AccountsStep::Unknown => Err(WireError {
                code: ErrorCode::Unsupported,
                message: "this server does not know that accounts step".into(),
            }),
        };
        self.reply(client, request, replied);
    }

    /// The accounts held here, and each provider's active one that is not
    /// its CLI's sign-in, as a window is told them.
    pub(super) fn held_now(&self) -> (Vec<WireHeldAccount>, Vec<WireActiveAccount>) {
        (self.held.list((self.clock)()), (&self.held.active()).into())
    }

    /// Tell every window the accounts held here, as they are now.
    pub(super) fn tell_held_accounts(&mut self) {
        let (accounts, active) = self.held_now();
        self.say(ServerMessage::HeldAccounts { accounts, active });
    }

    /// Tell every window of each held account that came within a warning
    /// of its expiry.
    pub(super) fn warn_expiring(&mut self) {
        for warning in self.held.due((self.clock)()) {
            self.say(warning);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, made_ms: i64) -> Record {
        Record {
            id: AccountId::new(id),
            provider: Provider::Claude,
            label: AccountLabel {
                name: Some(format!("{id}@example.com")),
                plan: None,
            },
            made_ms,
            warned: BTreeSet::new(),
        }
    }

    /// Each threshold warns once, and a reopened keep remembers it; a
    /// renewed token is warned of afresh.
    #[test]
    fn an_expiry_is_warned_of_once_per_threshold() {
        let settings = crate::tests::scratch("held-expiry");
        let token = Withheld::new("not-a-real-token");
        let held = Accounts::open(&settings, Vault::Files);
        held.put(record("work", 0), &token).unwrap();
        let expires = LIFETIME_MS;
        let days = |messages: Vec<ServerMessage>| -> Vec<u16> {
            messages
                .into_iter()
                .map(|message| match message {
                    ServerMessage::AccountExpiring { days, .. } => days,
                    other => panic!("an expiry warning: {other:?}"),
                })
                .collect()
        };
        assert_eq!(days(held.due(expires - 20 * DAY_MS)), Vec::<u16>::new());
        assert_eq!(held.list(expires - 13 * DAY_MS)[0].status, WireHeldStatus::Expiring);
        assert_eq!(days(held.due(expires - 13 * DAY_MS)), [14]);
        assert_eq!(days(held.due(expires - 12 * DAY_MS)), Vec::<u16>::new());

        let reopened = Accounts::open(&settings, Vault::Files);
        assert_eq!(days(reopened.due(expires - 12 * DAY_MS)), Vec::<u16>::new(), "a restart repeats none");
        assert_eq!(days(reopened.due(expires - 2 * DAY_MS)), [3]);
        assert_eq!(days(reopened.due(expires - DAY_MS)), Vec::<u16>::new());
        assert_eq!(days(reopened.due(expires + 1)), Vec::<u16>::new());
        assert_eq!(reopened.list(expires + 1)[0].status, WireHeldStatus::Expired);

        reopened.put(record("work", 0), &token).unwrap();
        assert_eq!(days(reopened.due(expires - DAY_MS)), Vec::<u16>::new(), "the same token again");
        reopened.put(record("work", DAY_MS), &token).unwrap();
        assert_eq!(days(reopened.due(expires + DAY_MS - 13 * DAY_MS)), [14], "a renewed one");
    }

    /// Two thresholds crossed at once are one warning, the nearer.
    #[test]
    fn a_late_look_gives_the_nearest_warning_alone() {
        let settings = crate::tests::scratch("held-late");
        let held = Accounts::open(&settings, Vault::Files);
        held.put(record("work", 0), &Withheld::new("not-a-real-token")).unwrap();
        let due = held.due(LIFETIME_MS - DAY_MS);
        assert!(matches!(due.as_slice(), [ServerMessage::AccountExpiring { days: 3, .. }]), "{due:?}");
        assert!(held.due(LIFETIME_MS - DAY_MS / 2).is_empty());
    }

    /// A start on an account this machine lacks names the account and the
    /// machine; one it holds gets its token.
    #[test]
    fn a_missing_account_is_named_with_its_machine() {
        let settings = crate::tests::scratch("held-missing");
        let held = Accounts::open(&settings, Vault::Files);
        held.put(record("work", 0), &Withheld::new("not-a-real-token")).unwrap();
        assert_eq!(held.token(&AccountId::new("work")).unwrap().reveal(), "not-a-real-token");
        let error = held.token(&AccountId::new("home")).unwrap_err();
        assert!(error.contains("home") && error.contains(&held.machine), "{error}");
        assert!(held.put(record("../escape", 0), &Withheld::new("x")).is_err(), "an id no file may be named for");
    }
}

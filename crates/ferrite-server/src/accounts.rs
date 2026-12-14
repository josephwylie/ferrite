//! This machine's copy of the accounts every linked computer holds (ADR
//! 0055), the Endpoints among them (ADR 0056), each provider's active
//! account, and a window's `accounts` (`Op::Accounts`), a step at a time.
//!
//! The copy is an `AccountSet`: a record per account, held or removed, and
//! each provider's active account, each with when it changed. Every change
//! here, the operator's or one a window carries from another machine, is
//! taken only if it is later than what is here, so copies agree whatever
//! order changes reach them in. The records are kept in
//! `<settings>/accounts/accounts.json`. Each held account's token, or an
//! Endpoint's key, is kept in the system's credential store, under
//! `app.ferrite.accounts` and the account's id; a machine with no store it can write (a headless Linux
//! `ferrited`) keeps it in a private file beside the records, as a remote
//! link's own files are kept. A removed account keeps a marker and no
//! token: the token is deleted as it is marked. No setup sync moves any of
//! it. No log line, error or `Debug` holds a token, and only the window's
//! protocol carries one: `take` answers it as `Withheld`.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ferrite_core::account::{Account, AccountId, AccountLabel, AccountSet, ActiveAccounts, Held, Record, Token, TOKEN_LIFETIME_MS};
use ferrite_core::endpoint::EndpointName;
use ferrite_core::machine::remote::{random_secret, write_private};
use ferrite_core::endpoint::{Address, Endpoint};
use ferrite_core::protocol::{
    AccountsStep, Done, ErrorCode, ServerMessage, WireError, WireHeldAccount, WireHeldEndpoint, WireHeldStatus,
    Withheld,
};
use ferrite_core::provider::Provider;
use ferrite_engine::connection::Heard;
use ferrite_engine::providers::sign_in::{Finished, SignIn};
use ferrite_engine::providers::Backing;
use ferrite_engine::spawner::Credentials;
use serde::{Deserialize, Serialize};

use super::{failed, ClientId, Server};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// The days before its expiry an account is warned of, each once, the
/// first also when its status reads `expiring`.
const WARNINGS: [u16; 2] = [14, 3];
/// The system credential store's service for the tokens.
const SERVICE: &str = "app.ferrite.accounts";

/// A held account's record as the file keeps it: everything but its token.
#[derive(Serialize, Deserialize)]
struct Kept {
    id: AccountId,
    provider: Provider,
    #[serde(default)]
    label: AccountLabel,
    /// When its token was made, in milliseconds since the epoch.
    made_ms: i64,
    /// When its record last changed. A file before it has none: when its
    /// token was made.
    #[serde(default)]
    changed_ms: Option<i64>,
    /// The expiry warnings given here, by their days: a restart repeats none.
    #[serde(default)]
    warned: BTreeSet<u16>,
}

/// A removed account's marker as the file keeps it.
#[derive(Serialize, Deserialize)]
struct Removed {
    id: AccountId,
    changed_ms: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct Records {
    #[serde(default)]
    accounts: Vec<Kept>,
    #[serde(default)]
    removed: Vec<Removed>,
    /// Each provider's active account as it was set; a file before it has
    /// none, and every provider is on its CLI's sign-in.
    #[serde(default)]
    active: ActiveAccounts,
    /// The Endpoints held, each but its key; a file before them has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    endpoints: Vec<WireHeldEndpoint>,
}

/// This machine's copy of the set, and the expiry warnings given here,
/// which are this machine's own.
#[derive(Default)]
struct Replica {
    set: AccountSet,
    warned: BTreeMap<AccountId, BTreeSet<u16>>,
}

impl From<Records> for Replica {
    fn from(records: Records) -> Self {
        let mut copy = Replica::default();
        for kept in records.accounts {
            copy.set.apply(Record {
                id: kept.id.clone(),
                changed_ms: kept.changed_ms.unwrap_or(kept.made_ms),
                held: Some(Held::Token(Token {
                    provider: kept.provider,
                    label: kept.label,
                    made_ms: kept.made_ms,
                })),
            });
            copy.warned.insert(kept.id, kept.warned);
        }
        for kept in records.endpoints {
            match kept.endpoint.to_core(kept.made_ms) {
                Ok(endpoint) => {
                    copy.set.apply(Record {
                        id: kept.id,
                        changed_ms: kept.changed_ms,
                        held: Some(Held::Endpoint(endpoint)),
                    });
                }
                Err(error) => ferrite_core::log!("server: the Endpoint {} could not be read: {error}", kept.id.as_str()),
            }
        }
        for removed in records.removed {
            copy.set.apply(Record {
                id: removed.id,
                changed_ms: removed.changed_ms,
                held: None,
            });
        }
        for (provider, account, set_ms) in records.active.iter() {
            copy.set.activate(provider, account.clone(), set_ms);
        }
        copy
    }
}

impl Replica {
    fn records(&self) -> Records {
        let mut records = Records {
            active: self.set.active().clone(),
            endpoints: self.set.endpoints_wire(),
            ..Records::default()
        };
        for record in self.set.records() {
            match &record.held {
                Some(Held::Token(held)) => records.accounts.push(Kept {
                    id: record.id.clone(),
                    provider: held.provider,
                    label: held.label.clone(),
                    made_ms: held.made_ms,
                    changed_ms: Some(record.changed_ms),
                    warned: self.warned.get(&record.id).cloned().unwrap_or_default(),
                }),
                Some(Held::Endpoint(_)) => {}
                None => records.removed.push(Removed {
                    id: record.id.clone(),
                    changed_ms: record.changed_ms,
                }),
            }
        }
        records
    }

    /// The held account `id`, or why this machine cannot run on it, in
    /// words that name it and `machine`.
    fn held(&self, id: &AccountId, machine: &str) -> Result<&Held, String> {
        self.set
            .held(id)
            .ok_or_else(|| format!("{machine} does not hold the account {}", id.as_str()))
    }
}

/// What a held account is called in a sentence: its name, else its id.
fn called<'a>(id: &'a AccountId, held: &'a Held) -> &'a str {
    held.token().and_then(|token| token.label.name.as_deref()).unwrap_or(id.as_str())
}

/// A held account as a window shows it, with how its token stands here.
fn wire(id: &AccountId, changed_ms: i64, held: &Token, now_ms: i64) -> WireHeldAccount {
    let expires_ms = held.made_ms + TOKEN_LIFETIME_MS;
    let left = expires_ms - now_ms;
    let status = if left <= 0 {
        WireHeldStatus::Expired
    } else if left <= i64::from(WARNINGS[0]) * DAY_MS {
        WireHeldStatus::Expiring
    } else {
        WireHeldStatus::Active
    };
    WireHeldAccount {
        id: id.clone(),
        provider: held.provider,
        label: held.label.clone(),
        made_ms: held.made_ms,
        expires_ms,
        status,
        changed_ms: Some(changed_ms),
    }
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

/// This machine's copy of the accounts. The Server owns it; its Sessions'
/// spawner reads their tokens (`Credentials`).
pub(crate) struct Accounts {
    /// `<settings>/accounts`.
    dir: PathBuf,
    vault: Vault,
    /// What this machine is called, for a start that fails here.
    machine: String,
    copy: Mutex<Replica>,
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
            copy: Mutex::new(records.into()),
        }
    }

    fn copy(&self) -> MutexGuard<'_, Replica> {
        self.copy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Each provider's active account here, as a Thread runs on it.
    pub(super) fn active(&self) -> ActiveAccounts {
        self.copy().set.in_effect()
    }

    fn save(&self, copy: &Replica) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(&copy.records())?;
        write_private(&self.dir.join("accounts.json"), &bytes)
    }

    /// Make `account` `provider`'s active one as set at `set_ms`, unless a
    /// later setting stands: whether it changed. Set by the operator here
    /// (`asked`), a held account this machine lacks, or another
    /// provider's, is refused in words that name it and the machine; one
    /// a window carries from another machine is taken, and a Thread on it
    /// fails its start here by name until the account arrives.
    fn activate(&self, provider: Provider, account: Account, set_ms: i64, asked: bool) -> Result<bool, String> {
        let mut copy = self.copy();
        if let (true, Account::Held(id)) = (asked, &account) {
            let held = copy.held(id, &self.machine)?;
            if held.endpoint().is_some() {
                return Err(endpoint_refused(id));
            }
            if held.provider() != provider {
                return Err(format!("{} is a {} account, not a {provider} one", called(id, held), held.provider()));
            }
        }
        let changed = copy.set.activate(provider, account, set_ms);
        if changed {
            self.save(&copy).map_err(|error| error.to_string())?;
        }
        Ok(changed)
    }

    /// The accounts held here, with how each token stands at `now_ms`.
    pub(super) fn list(&self, now_ms: i64) -> Vec<WireHeldAccount> {
        let copy = self.copy();
        copy.set
            .records()
            .filter_map(|record| record.held.as_ref()?.token().map(|held| wire(&record.id, record.changed_ms, held, now_ms)))
            .collect()
    }

    /// Each Endpoint held here and what it served when last asked: the
    /// rows Claude's catalog lists.
    pub(super) fn endpoints(&self) -> Vec<(ferrite_core::endpoint::EndpointName, Vec<String>)> {
        self.copy()
            .set
            .endpoints()
            .map(|(name, endpoint)| (name, endpoint.models.clone()))
            .collect()
    }

    /// Keep `token` as `record`'s account, unless its record here changed
    /// later: whether it was kept. A token made at another time is a
    /// renewal, warned of afresh.
    fn put(&self, record: Record, token: &Withheld) -> io::Result<bool> {
        if !well_formed(&record.id) {
            return Err(io::Error::other(format!("{:?} is no account id", record.id.as_str())));
        }
        let made_ms = record.held.as_ref().map(Held::made_ms);
        let mut copy = self.copy();
        let mut next = copy.set.clone();
        if !next.apply(record.clone()) {
            return Ok(false);
        }
        self.keep(&record.id, token)?;
        if copy.set.held(&record.id).map(Held::made_ms) != made_ms {
            copy.warned.remove(&record.id);
        }
        copy.set = next;
        self.save(&copy)?;
        Ok(true)
    }

    fn take(&self, id: &AccountId) -> Result<Withheld, String> {
        let copy = self.copy();
        let held = copy.held(id, &self.machine)?;
        self.read(id).ok_or_else(|| {
            format!(
                "The token of {} on {} could not be read. Unlock its credential store, or put the account there again.",
                called(id, held),
                self.machine
            )
        })
    }

    /// Mark `id` removed as at `changed_ms`, unless its record here changed
    /// later, and delete its token: whether it was marked. Removed by the
    /// operator here (`asked`), only an account held here is.
    fn remove(&self, id: &AccountId, changed_ms: i64, asked: bool) -> io::Result<bool> {
        let mut copy = self.copy();
        if asked && copy.set.held(id).is_none() {
            return Ok(false);
        }
        let marker = Record {
            id: id.clone(),
            changed_ms,
            held: None,
        };
        if !copy.set.apply(marker) {
            return Ok(false);
        }
        copy.warned.remove(id);
        self.forget(id);
        self.save(&copy)?;
        Ok(true)
    }

    /// Forget each removal older than a token's life at `now_ms`: whether
    /// any was.
    fn prune(&self, now_ms: i64) -> bool {
        let mut copy = self.copy();
        let pruned = copy.set.prune(now_ms);
        if pruned {
            if let Err(error) = self.save(&copy) {
                ferrite_core::log!("server: the held accounts could not be written: {error}");
            }
        }
        pruned
    }

    /// The expiry warnings due at `now_ms`, each given once: the nearest
    /// threshold crossed, the further ones it passed with it kept as given.
    fn due(&self, now_ms: i64) -> Vec<ServerMessage> {
        let mut copy = self.copy();
        let Replica { set, warned } = &mut *copy;
        let mut due = Vec::new();
        for record in set.records() {
            let Some(held) = record.held.as_ref().and_then(Held::token) else {
                continue;
            };
            let expires_ms = held.made_ms + TOKEN_LIFETIME_MS;
            let left = expires_ms - now_ms;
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
            let given = warned.entry(record.id.clone()).or_default();
            if given.contains(&days) {
                continue;
            }
            given.extend(crossed);
            due.push(ServerMessage::AccountExpiring {
                id: record.id.clone(),
                provider: held.provider,
                name: held.label.name.clone(),
                expires_ms,
                days,
            });
        }
        if !due.is_empty() {
            if let Err(error) = self.save(&copy) {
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

    /// This machine's copy as `held_accounts` tells a window it.
    fn message(&self, now_ms: i64) -> ServerMessage {
        let accounts = self.list(now_ms);
        let copy = self.copy();
        ServerMessage::HeldAccounts {
            accounts,
            active: copy.set.active().into(),
            removed: Some(copy.set.removed_wire()),
            endpoints: copy.set.endpoints_wire(),
        }
    }
}

impl Accounts {
    /// Why nothing starts here on the account `id`, when this machine
    /// does not hold it: in words that name it and the machine.
    pub(super) fn lacks(&self, id: &AccountId) -> Option<String> {
        let held = self.copy().set.held(id).is_some();
        (!held).then(|| {
            format!(
                "This Thread runs on {}, which {} does not hold, so it did not start: it never runs on another account in its place.",
                id.as_str(),
                self.machine
            )
        })
    }
}

impl Credentials for Accounts {
    fn backing(&self, id: &AccountId) -> Result<Backing, String> {
        if let Some(refusal) = self.lacks(id) {
            return Err(refusal);
        }
        let secret = self.take(id)?;
        let endpoint = self.copy().set.held(id).and_then(Held::endpoint).cloned();
        Ok(match endpoint {
            Some(endpoint) => Backing::Endpoint {
                name: EndpointName::parse(id.as_str())?,
                address: endpoint.address,
                key: secret,
                context: endpoint.context,
            },
            None => Backing::Token(secret),
        })
    }
}

/// Why the Endpoint `id` is never a provider's active account, nor a
/// Thread's pin: a Thread runs on it by picking one of its models.
fn endpoint_refused(id: &AccountId) -> String {
    format!(
        "{} is a self-hosted server: a Thread runs on it by picking one of its models, never as its account.",
        id.as_str()
    )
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
    makes: Makes,
}

/// What an account being added becomes.
#[derive(Clone)]
enum Makes {
    /// A new account, called what the operator named it.
    New { name: Option<String> },
    /// A new token of this account, which keeps its name.
    Renewal(AccountId),
}

impl Server {
    pub(super) fn accounts(&mut self, client: ClientId, request: u64, step: &AccountsStep) {
        let now_ms = (self.clock)();
        let replied = match step {
            AccountsStep::List => {
                let accounts = self.held.list(now_ms);
                let copy = self.held.copy();
                Ok(Some(Done::HeldAccounts {
                    accounts,
                    active: copy.set.active().into(),
                    endpoints: copy.set.endpoints_wire(),
                }))
            }
            AccountsStep::Start { name } => {
                let name = name.as_deref().map(str::trim).filter(|name| !name.is_empty());
                self.start_adding(client, request, Makes::New { name: name.map(str::to_owned) });
                return;
            }
            AccountsStep::Renew { id } => {
                let refused = self.held.copy().held(id, &self.held.machine).err();
                match refused {
                    None => {
                        self.start_adding(client, request, Makes::Renewal(id.clone()));
                        return;
                    }
                    Some(refusal) => Err(failed(refusal)),
                }
            }
            AccountsStep::Finish { code } => match self.adding.as_ref().filter(|adding| adding.client == client) {
                Some(adding) => {
                    let held = Arc::clone(&self.held);
                    let clock = Arc::clone(&self.clock);
                    let makes = adding.makes.clone();
                    let answer = self.answer_later(client, request);
                    adding.sign_in.finish(Some(code.clone()), move |finished| {
                        answer(match finished {
                            Ok(Finished::Token(token)) => {
                                let now_ms = clock();
                                let (id, label) = match makes {
                                    Makes::New { name } => (
                                        AccountId::new(format!("claude-{}", random_secret(6))),
                                        AccountLabel { name, plan: None },
                                    ),
                                    Makes::Renewal(id) => {
                                        let label = held.copy().set.token(&id).map(|held| held.label.clone()).unwrap_or_default();
                                        (id, label)
                                    }
                                };
                                let subscription = Token {
                                    provider: Provider::Claude,
                                    label,
                                    made_ms: now_ms,
                                };
                                let shown = wire(&id, now_ms, &subscription, now_ms);
                                let record = Record {
                                    id,
                                    changed_ms: now_ms,
                                    held: Some(Held::Token(subscription)),
                                };
                                held.put(record, &token)
                                    .map(|_| Some(Done::AccountAdded { account: shown }))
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
                changed_ms,
                endpoint,
            } => {
                let held = match endpoint {
                    None => Ok(Held::Token(Token {
                        provider: *provider,
                        label: label.clone(),
                        made_ms: *made_ms,
                    })),
                    Some(endpoint) => endpoint.to_core(*made_ms).map(Held::Endpoint),
                };
                let put = held.map_err(io::Error::other).and_then(|held| {
                    let record = Record {
                        id: id.clone(),
                        changed_ms: changed_ms.unwrap_or(now_ms),
                        held: Some(held),
                    };
                    self.held.put(record, token)
                });
                if let Ok(true) = put {
                    self.accounts_changed();
                }
                put.map(|changed| Some(Done::Changed { changed }))
                    .map_err(|error| failed(error.to_string()))
            }
            AccountsStep::Remove { id, changed_ms } => {
                let removed = self.held.remove(id, changed_ms.unwrap_or(now_ms), changed_ms.is_none());
                if let Ok(true) = removed {
                    self.engine.end_account_sessions(&Account::Held(id.clone()));
                    self.accounts_changed();
                }
                removed
                    .map(|changed| Some(Done::Changed { changed }))
                    .map_err(|error| failed(error.to_string()))
            }
            AccountsStep::Activate {
                provider,
                account,
                set_ms,
            } => match Account::try_from(account) {
                Ok(account) => {
                    let activated = self.held.activate(*provider, account, set_ms.unwrap_or(now_ms), set_ms.is_none());
                    if let Ok(true) = activated {
                        self.accounts_changed();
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
            AccountsStep::ReadUsage => {
                let held = self
                    .held
                    .list(now_ms)
                    .into_iter()
                    .filter(|held| held.status != WireHeldStatus::Expired)
                    .map(|held| (held.provider, Account::Held(held.id)));
                let cli = Provider::ALL.into_iter().map(|provider| (provider, Account::Cli));
                let changed = self.engine.read_missing_usage(held.chain(cli));
                Ok(Some(Done::Changed { changed }))
            }
            AccountsStep::Connect {
                name,
                address,
                key,
                context,
            } => match self.connecting(name, address) {
                Ok((name, address)) => {
                    let key = key
                        .clone()
                        .filter(|key| !key.reveal().trim().is_empty())
                        .unwrap_or_else(|| Withheld::new("none"));
                    let endpoint = Endpoint {
                        address,
                        models: Vec::new(),
                        context: *context,
                        made_ms: now_ms,
                    };
                    self.ask_endpoint(client, request, name.account_id(), endpoint, key);
                    return;
                }
                Err(refusal) => Err(failed(refusal)),
            },
            AccountsStep::Refresh { id } => {
                let copy = self.held.copy();
                let held = copy.held(id, &self.held.machine).map(|held| held.endpoint().cloned());
                drop(copy);
                match held {
                    Ok(Some(endpoint)) => match self.held.read(id) {
                        Some(key) => {
                            self.ask_endpoint(client, request, id.clone(), endpoint, key);
                            return;
                        }
                        None => Err(failed(format!(
                            "The key of {} on {} could not be read. Unlock its credential store, or add it again.",
                            id.as_str(),
                            self.held.machine
                        ))),
                    },
                    Ok(None) => Err(failed(format!("{} is no self-hosted server.", id.as_str()))),
                    Err(refusal) => Err(failed(refusal)),
                }
            }
            AccountsStep::Unknown => Err(WireError {
                code: ErrorCode::Unsupported,
                message: "this server does not know that accounts step".into(),
            }),
        };
        self.reply(client, request, replied);
    }

    /// The Endpoint the operator typed, made a name and an address, unless
    /// either is none or the name is held already.
    fn connecting(&self, name: &str, address: &str) -> Result<(EndpointName, Address), String> {
        let name = EndpointName::slug(name)?;
        let address = Address::parse(address)?;
        if self.held.copy().set.held(&name.account_id()).is_some() {
            return Err(format!("{name} is held already: give the server another name, or remove {name} first."));
        }
        Ok((name, address))
    }

    /// Off the pump, ask the Endpoint `id` what it serves, and keep
    /// `endpoint` with that list and `key`, a change of its record only
    /// when the list is new. Replied `endpoint`, or why not, in words.
    fn ask_endpoint(&self, client: ClientId, request: u64, id: AccountId, endpoint: Endpoint, key: Withheld) {
        let held = Arc::clone(&self.held);
        let clock = Arc::clone(&self.clock);
        let answer = self.answer_later(client, request);
        let asked = std::thread::Builder::new().name("ferrite-endpoint".into()).spawn(move || {
            let kept = EndpointName::parse(id.as_str())
                .and_then(|name| ferrite_engine::providers::endpoint::models(&name, &endpoint.address, &key))
                .and_then(|models| {
                    let standing = held.copy().set.record(&id).cloned();
                    let unchanged = standing
                        .as_ref()
                        .filter(|record| record.held.as_ref().and_then(Held::endpoint).is_some_and(|kept| kept.models == models));
                    let record = match unchanged {
                        Some(record) => record.clone(),
                        None => {
                            let record = Record {
                                id: id.clone(),
                                changed_ms: clock(),
                                held: Some(Held::Endpoint(Endpoint { models, ..endpoint })),
                            };
                            held.put(record.clone(), &key).map_err(|error| error.to_string())?;
                            record
                        }
                    };
                    WireHeldEndpoint::of(&record).ok_or_else(|| format!("{} is no self-hosted server.", id.as_str()))
                });
            answer(kept.map(|endpoint| Some(Done::Endpoint { endpoint })).map_err(failed));
        });
        if let Err(error) = asked {
            ferrite_core::log!("server: an Endpoint could not be asked: {error}");
        }
    }

    /// How a reply made off the pump reaches `client`.
    fn answer_later(&self, client: ClientId, request: u64) -> impl Fn(Result<Option<Done>, WireError>) + Send + 'static {
        let heard = self.heard.clone();
        move |answer| {
            let _ = heard.send(Heard::Answered(client, request, answer));
        }
    }

    /// End any account being added and start `claude setup-token` for
    /// `client`: a new account's, or a renewal's.
    fn start_adding(&mut self, client: ClientId, request: u64, makes: Makes) {
        self.adding = None;
        let answer = self.answer_later(client, request);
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
        self.adding = Some(Adding {
            client,
            sign_in,
            makes,
        });
    }

    /// The copy here changed: its Threads follow it, Claude's catalog
    /// lists its Endpoints, and every window is told.
    pub(super) fn accounts_changed(&mut self) {
        self.accounts_to_engine();
        self.tell_held_accounts();
    }

    /// Tell the Engine what the copy here says: each provider's active
    /// account, and the Endpoints and what each serves.
    pub(super) fn accounts_to_engine(&mut self) {
        self.engine.set_active_accounts(self.held.active());
        self.engine.set_endpoints(self.held.endpoints());
    }

    /// This machine's copy of the accounts, as a window is told it.
    pub(super) fn held_now(&self) -> ServerMessage {
        self.held.message((self.clock)())
    }

    /// Tell every window this machine's copy of the accounts, as it is now.
    pub(super) fn tell_held_accounts(&mut self) {
        let message = self.held_now();
        self.say(message);
    }

    /// Tell every window of each held account that came within a warning
    /// of its expiry, and forget each removal older than a token's life.
    pub(super) fn warn_expiring(&mut self) {
        let now_ms = (self.clock)();
        for warning in self.held.due(now_ms) {
            self.say(warning);
        }
        if self.held.prune(now_ms) {
            self.tell_held_accounts();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, made_ms: i64) -> Record {
        Record {
            id: AccountId::new(id),
            changed_ms: made_ms,
            held: Some(Held::Token(Token {
                provider: Provider::Claude,
                label: AccountLabel {
                    name: Some(format!("{id}@example.com")),
                    plan: None,
                },
                made_ms,
            })),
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
        let expires = TOKEN_LIFETIME_MS;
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
        let due = held.due(TOKEN_LIFETIME_MS - DAY_MS);
        assert!(matches!(due.as_slice(), [ServerMessage::AccountExpiring { days: 3, .. }]), "{due:?}");
        assert!(held.due(TOKEN_LIFETIME_MS - DAY_MS / 2).is_empty());
    }

    /// A start on an account this machine lacks names the account and the
    /// machine; one it holds gets its token.
    #[test]
    fn a_missing_account_is_named_with_its_machine() {
        let settings = crate::tests::scratch("held-missing");
        let held = Accounts::open(&settings, Vault::Files);
        held.put(record("work", 0), &Withheld::new("not-a-real-token")).unwrap();
        let Ok(Backing::Token(token)) = held.backing(&AccountId::new("work")) else {
            panic!("work's token");
        };
        assert_eq!(token.reveal(), "not-a-real-token");
        let error = held.backing(&AccountId::new("home")).unwrap_err();
        assert!(error.contains("home") && error.contains(&held.machine), "{error}");
        assert!(held.put(record("../escape", 0), &Withheld::new("x")).is_err(), "an id no file may be named for");
    }

    /// A removed account keeps a marker and no token, here or on disk; a
    /// put from before the removal neither revives it nor keeps its token,
    /// and a removal from before the record changes nothing.
    #[test]
    fn a_removed_record_holds_no_token() {
        let settings = crate::tests::scratch("held-removed");
        let held = Accounts::open(&settings, Vault::Files);
        let work = AccountId::new("work");
        assert!(held.put(record("work", 10), &Withheld::new("not-a-real-token")).unwrap());
        assert!(!held.remove(&work, 9, false).unwrap(), "a removal from before it");
        assert!(held.remove(&work, 20, true).unwrap());
        assert!(!held.remove(&work, 21, true).unwrap(), "the operator removes only what is held");
        assert!(!held.put(record("work", 15), &Withheld::new("not-a-real-token")).unwrap());
        assert!(held.take(&work).is_err());
        assert!(held.list(0).is_empty());
        let reopened = Accounts::open(&settings, Vault::Files);
        assert_eq!(reopened.copy().set.record(&work).map(|record| (record.changed_ms, record.held.is_none())), Some((20, true)));
        let on_disk: Vec<_> = std::fs::read_dir(settings.join("accounts"))
            .unwrap()
            .flatten()
            .filter(|entry| std::fs::read_to_string(entry.path()).is_ok_and(|text| text.contains("not-a-real-token")))
            .collect();
        assert!(on_disk.is_empty(), "no file keeps its token");
    }
}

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
//! `app.ferrite.accounts` and the account's id; a machine with no store it
//! can write (a headless Linux `ferrited`) keeps it in a private file
//! beside the records, as a remote link's own files are kept. A removed
//! account keeps a marker and no token: the token is deleted as it is
//! marked. No setup sync moves any of it. No log line, error or `Debug`
//! holds a token, and only the window's protocol carries one: `take`
//! answers it as `Withheld`.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ferrite_core::account::{Account, AccountId, AccountLabel, AccountSet, ActiveAccounts, Held, Record, Token, TOKEN_LIFETIME_MS};
use ferrite_core::endpoint::{Address, Endpoint, EndpointName, Hosting, Kind, Reported, Whose};
use ferrite_core::machine::remote::random_secret;
use ferrite_core::protocol::{
    AccountsStep, Done, ErrorCode, ServerMessage, WireError, WireHeldAccount, WireHeldEndpoint, WireHeldStatus,
    WireHosting, WireReported, Withheld,
};
use ferrite_core::server::ServerId;
use ferrite_core::provider::Provider;
use ferrite_engine::connection::Heard;
use ferrite_engine::store::{Change, Document, Documents, Receipt};
use ferrite_engine::providers::sign_in::{Finished, SignIn};
use ferrite_engine::providers::endpoint::Unanswered;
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

/// An Endpoint's record as the file keeps it: everything but its key.
#[derive(Serialize, Deserialize)]
struct KeptEndpoint {
    id: AccountId,
    /// Read one Endpoint at a time, so one address this build refuses
    /// loses that Endpoint alone.
    address: String,
    #[serde(default)]
    models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<u32>,
    made_ms: i64,
    changed_ms: i64,
    /// Read one Endpoint at a time, as its address is.
    #[serde(default)]
    home: Option<ServerId>,
    /// How this machine hosts it, when it is its home, kept as a window
    /// sends it and read as one is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hosting: Option<WireHosting>,
    /// What its server said of itself when this machine, its home, last
    /// asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reported: Option<WireReported>,
}

impl KeptEndpoint {
    fn of(id: &AccountId, changed_ms: i64, endpoint: &Endpoint, hosting: Option<&Hosting>, reported: Option<&Reported>) -> Self {
        Self {
            id: id.clone(),
            address: endpoint.address.to_string(),
            models: endpoint.models.clone(),
            context: endpoint.context,
            made_ms: endpoint.made_ms,
            changed_ms,
            home: Some(endpoint.home.clone()),
            hosting: hosting.map(WireHosting::from),
            reported: reported.map(|reported| WireReported::from(*reported)),
        }
    }

    /// Its record, hosting and what its server reported, or why it is
    /// none.
    fn read(self) -> Result<(Record, Option<Hosting>, Option<Reported>), String> {
        let hosting = self.hosting.as_ref().map(WireHosting::to_core).transpose()?;
        let reported = self.reported.map(Reported::from);
        let record = Record {
            id: self.id,
            changed_ms: self.changed_ms,
            held: Some(Held::Endpoint(Endpoint {
                address: Address::parse(&self.address)?,
                models: self.models,
                context: self.context,
                made_ms: self.made_ms,
                home: self.home.ok_or("it names no home")?,
            })),
        };
        Ok((record, hosting, reported))
    }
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
    endpoints: Vec<KeptEndpoint>,
}

/// This machine's copy of the set, and what is this machine's own: the
/// expiry warnings given here, and how it hosts each Endpoint it is home
/// to and what that server last said of itself.
#[derive(Clone)]
struct Replica {
    set: AccountSet,
    warned: BTreeMap<AccountId, BTreeSet<u16>>,
    hosting: BTreeMap<AccountId, Hosting>,
    reported: BTreeMap<AccountId, Reported>,
    /// This machine's Server.
    home: ServerId,
}

impl Replica {
    fn read(records: Records, home: ServerId) -> Self {
        let mut copy = Replica {
            set: AccountSet::default(),
            warned: BTreeMap::new(),
            hosting: BTreeMap::new(),
            reported: BTreeMap::new(),
            home,
        };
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
            let id = kept.id.clone();
            match kept.read() {
                Ok((record, hosting, reported)) => {
                    copy.set.apply(record);
                    if let Some(hosting) = hosting {
                        copy.hosting.insert(id.clone(), hosting);
                    }
                    if let Some(reported) = reported {
                        copy.reported.insert(id, reported);
                    }
                }
                Err(error) => ferrite_core::log!("server: the Endpoint {} could not be read: {error}", id.as_str()),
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
        copy.tidy();
        copy
    }

    /// Forget the hosting, and what its server said, of each Endpoint this
    /// machine is no longer home to: removed, or replaced by a record
    /// homed elsewhere.
    fn tidy(&mut self) {
        let Replica { set, hosting, reported, home, .. } = self;
        let homed = |id: &AccountId| set.held(id).and_then(Held::endpoint).is_some_and(|endpoint| endpoint.home == *home);
        hosting.retain(|id, _| homed(id));
        reported.retain(|id, _| homed(id));
    }

    /// The Endpoint `id` and how it is hosted here, when this machine is
    /// its home.
    fn hosted(&self, id: &AccountId) -> Option<(Endpoint, Hosting)> {
        let endpoint = self.set.held(id)?.endpoint()?;
        (endpoint.home == self.home).then(|| (endpoint.clone(), self.hosting.get(id).cloned().unwrap_or_default()))
    }

    /// Its Endpoints as `held_accounts` lists them: each it is home to with
    /// how it hosts it.
    fn endpoints_shown(&self) -> Vec<WireHeldEndpoint> {
        let mut shown = self.set.endpoints_wire();
        for endpoint in &mut shown {
            self.show_hosting(endpoint);
        }
        shown
    }

    /// `endpoint` with how this machine hosts it, and what its server said
    /// of itself, when it is its home.
    fn show_hosting(&self, endpoint: &mut WireHeldEndpoint) {
        if endpoint.endpoint.home == self.home {
            endpoint.hosting = Some(self.hosting.get(&endpoint.id).map(WireHosting::from).unwrap_or_default());
            endpoint.reported = self.reported.get(&endpoint.id).map(|reported| WireReported::from(*reported));
        }
    }

    /// `record` as a window is shown it, when it is an Endpoint.
    fn shown(&self, record: &Record) -> Option<WireHeldEndpoint> {
        let mut shown = WireHeldEndpoint::of(record)?;
        self.show_hosting(&mut shown);
        Some(shown)
    }

    /// Whether `record` is of an Endpoint this machine is home to.
    fn homed_here(&self, record: Option<&Record>) -> bool {
        record
            .and_then(|record| record.held.as_ref())
            .and_then(Held::endpoint)
            .is_some_and(|endpoint| endpoint.home == self.home)
    }

    fn records(&self) -> Records {
        let mut records = Records {
            active: self.set.active().clone(),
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
                Some(Held::Endpoint(endpoint)) => records.endpoints.push(KeptEndpoint::of(
                    &record.id,
                    record.changed_ms,
                    endpoint,
                    self.hosting.get(&record.id),
                    self.reported.get(&record.id),
                )),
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
    documents: Documents,
    copy: Mutex<Document<Replica>>,
}

impl Accounts {
    /// The copy kept in `settings`, of the Server `home`, saved through the
    /// lanes `documents` hands to.
    pub(crate) fn open(documents: &Documents, settings: &Path, vault: Vault, home: ServerId) -> Self {
        let documents = documents.unasked();
        let dir = settings.join("accounts");
        let records = match documents.read(&dir.join("accounts.json")) {
            Ok(None) => Records::default(),
            Ok(Some(bytes)) => serde_json::from_slice::<Records>(&bytes).unwrap_or_else(|error| {
                ferrite_core::log!("server: the held accounts could not be read: {error}");
                Records::default()
            }),
            Err(error) => {
                ferrite_core::log!("server: the held accounts could not be read: {error}");
                Records::default()
            }
        };
        Self {
            documents,
            dir,
            vault,
            machine: super::delegates::this_computer(),
            copy: Mutex::new(Document::new(Replica::read(records, home))),
        }
    }

    /// The copy as it was last changed, saved yet or not. Nothing waits for
    /// the disk while it is held.
    fn copy(&self) -> MutexGuard<'_, Document<Replica>> {
        let mut copy = self.copy.lock().unwrap_or_else(PoisonError::into_inner);
        copy.settle();
        copy
    }

    /// Each provider's active account here, as a Thread runs on it.
    pub(super) fn active(&self) -> ActiveAccounts {
        self.copy().set.in_effect()
    }

    /// Change `copy` to `next`, saved once `after` is.
    fn change(&self, copy: &mut Document<Replica>, next: Replica, after: Option<Receipt>) -> io::Result<Receipt> {
        let whole = Change::Private(serde_json::to_vec_pretty(&next.records())?);
        let mut handed = None;
        copy.change(next, |mut made_from| {
            made_from.extend(after);
            let receipt = self.documents.promise(self.dir.join("accounts.json"), whole, made_from)?;
            Ok(handed.insert(receipt).clone())
        })?;
        Ok(handed.expect("it was handed over"))
    }

    /// `change` for what nobody asked for: refused, it is only logged.
    fn note(&self, copy: &mut Document<Replica>, next: Replica) {
        if let Err(error) = self.change(copy, next, None) {
            ferrite_core::log!("server: the held accounts could not be written: {error}");
        }
    }

    /// Make `account` `provider`'s active one as set at `set_ms`, unless a
    /// later setting stands: its save, if it changed. Set by the operator here
    /// (`asked`), a held account this machine lacks, or another
    /// provider's, is refused in words that name it and the machine; one
    /// a window carries from another machine is taken, and a Thread on it
    /// fails its start here by name until the account arrives.
    fn activate(&self, provider: Provider, account: Account, set_ms: i64, asked: bool) -> io::Result<Option<Receipt>> {
        let mut copy = self.copy();
        if let (true, Account::Held(id)) = (asked, &account) {
            let held = copy.held(id, &self.machine).map_err(io::Error::other)?;
            if held.endpoint().is_some() {
                return Err(io::Error::other(endpoint_refused(id)));
            }
            if held.provider() != provider {
                return Err(io::Error::other(format!("{} is a {} account, not a {provider} one", called(id, held), held.provider())));
            }
        }
        let mut next = Replica::clone(&copy);
        if !next.set.activate(provider, account, set_ms) {
            return Ok(None);
        }
        self.change(&mut copy, next, None).map(Some)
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
    /// later: whether it was kept. It waits for the disk.
    fn put(&self, record: Record, token: &Withheld, by: By) -> io::Result<bool> {
        match self.promise_put(record, token, by)? {
            Some(saved) => saved.wait().map(|()| true).map_err(io::Error::other),
            None => Ok(false),
        }
    }

    /// `put`, answering with its save. A token made at another time is a
    /// renewal, warned of afresh.
    fn promise_put(&self, record: Record, token: &Withheld, by: By) -> io::Result<Option<Receipt>> {
        if !well_formed(&record.id) {
            return Err(io::Error::other(format!("{:?} is no account id", record.id.as_str())));
        }
        if record.held.as_ref().is_some_and(|held| held.endpoint().is_some()) {
            EndpointName::parse(record.id.as_str()).map_err(io::Error::other)?;
        }
        let made_ms = record.held.as_ref().map(Held::made_ms);
        let mut copy = self.copy();
        let standing = copy.set.record(&record.id);
        let hosting = match by {
            By::Sync if standing == Some(&record) => return Ok(None),
            By::Sync if copy.homed_here(Some(&record)) || copy.homed_here(standing) => {
                return Err(io::Error::other(format!(
                    "{} was added on {}, its home, which alone changes it.",
                    record.id.as_str(),
                    self.machine
                )));
            }
            By::Sync => None,
            By::Here { standing: accepts, hosting } => {
                accepts(standing).map_err(io::Error::other)?;
                hosting
            }
        };
        let mut next = Replica::clone(&copy);
        if !next.set.apply(record.clone()) {
            return Ok(None);
        }
        if copy.set.held(&record.id).map(Held::made_ms) != made_ms {
            next.warned.remove(&record.id);
        }
        if let Some(hosting) = hosting {
            next.hosting.insert(record.id.clone(), hosting);
        }
        next.tidy();
        let kept = self.keep(&record.id, token)?;
        self.change(&mut copy, next, Some(kept)).map(Some)
    }

    fn take(&self, id: &AccountId) -> Result<Withheld, String> {
        self.with_secret(id, |copy| copy.held(id, &self.machine).map(drop)).map(|((), secret)| secret)
    }

    /// `record` as a window is shown it, when it is an Endpoint.
    fn shown(&self, record: &Record) -> Option<WireHeldEndpoint> {
        self.copy().shown(record)
    }

    /// What `of` finds in the copy, and `id`'s secret, both of one record:
    /// read again if the record changed while the secret was read, so a
    /// secret never meets another record's kind. It waits for the disk.
    fn with_secret<T>(
        &self,
        id: &AccountId,
        of: impl Fn(&Replica) -> Result<T, String>,
    ) -> Result<(T, Withheld), String> {
        loop {
            let (found, record) = {
                let copy = self.copy();
                (of(&copy)?, copy.set.record(id).cloned())
            };
            let secret = self.read(id);
            let copy = self.copy();
            if copy.set.record(id) != record.as_ref() {
                continue;
            }
            let held = copy.held(id, &self.machine)?;
            let secret = secret.ok_or_else(|| {
                format!(
                    "The token of {} on {} could not be read. Unlock its credential store, or put the account there again.",
                    called(id, held),
                    self.machine
                )
            })?;
            return Ok((found, secret));
        }
    }

    /// Mark `id` removed as at `changed_ms`, unless its record here changed
    /// later, and delete its token: the marker's save, if it was marked. Removed by the
    /// operator here (`asked`), only an account held here is, and it is
    /// stamped later than its record whatever this computer's clock says.
    /// Carried from another machine, it removes an Endpoint homed here too,
    /// and how it was hosted with it: a removal anywhere stands everywhere.
    fn promise_remove(&self, id: &AccountId, changed_ms: i64, asked: bool) -> io::Result<Option<Receipt>> {
        let mut copy = self.copy();
        let changed_ms = match (asked, copy.set.record(id)) {
            (true, Some(record)) if record.held.is_some() => changed_ms.max(record.changed_ms + 1),
            (true, _) => return Ok(None),
            (false, _) => changed_ms,
        };
        let marker = Record {
            id: id.clone(),
            changed_ms,
            held: None,
        };
        let mut next = Replica::clone(&copy);
        if !next.set.apply(marker) {
            return Ok(None);
        }
        next.warned.remove(id);
        next.tidy();
        // The token goes once its record says so: refused, both stay.
        let marked = self.change(&mut copy, next, None)?;
        self.forget(id, marked).map(Some)
    }

    /// The Server the Endpoint `name` is home to, when it is kept here.
    pub(crate) fn home_of(&self, name: &EndpointName) -> Option<ServerId> {
        let copy = self.copy();
        copy.set.held(&name.account_id()).and_then(Held::endpoint).map(|endpoint| endpoint.home.clone())
    }

    /// How this machine hosts the Endpoint `name`, when it is its home, its
    /// slots the operator's else as many as its server says it serves; or
    /// why not, in words.
    pub(crate) fn hosting(&self, name: &EndpointName) -> Result<Hosting, String> {
        let id = name.account_id();
        let copy = self.copy();
        let (_, hosting) = copy.hosted(&id).ok_or_else(|| self.not_home(name))?;
        let reported = copy.reported.get(&id).copied().unwrap_or_default();
        Ok(Hosting {
            slots: hosting.slots.or(reported.slots),
            ..hosting
        })
    }

    /// When the Endpoint `name`, homed here, was last added or changed:
    /// none when this machine is not its home.
    pub(crate) fn changed(&self, name: &EndpointName) -> Option<i64> {
        let id = name.account_id();
        let copy = self.copy();
        copy.hosted(&id)?;
        copy.set.record(&id).map(|record| record.changed_ms)
    }

    /// Which server the Endpoint `name`, homed here, said it is when last
    /// asked, if it did.
    pub(crate) fn kind(&self, name: &EndpointName) -> Option<Kind> {
        self.copy().reported.get(&name.account_id())?.kind
    }

    /// Keep what the server of the Endpoint `id`, homed here, said of
    /// itself when asked what it serves (none: it was not asked). Never
    /// refused: a copy that cannot be written is logged, and the add or
    /// change it came with stands.
    fn report(&self, id: &AccountId, reported: Option<Reported>) {
        let Some(reported) = reported else {
            return;
        };
        let mut copy = self.copy();
        if !copy.homed_here(copy.set.record(id)) || copy.reported.get(id).copied().unwrap_or_default() == reported {
            return;
        }
        let mut next = Replica::clone(&copy);
        match reported == Reported::default() {
            true => next.reported.remove(id),
            false => next.reported.insert(id.clone(), reported),
        };
        self.note(&mut copy, next);
    }

    /// Where the Endpoint `name` listens, and its key, when this machine is
    /// its home; or why not, in words.
    pub(crate) fn reach(&self, name: &EndpointName) -> Result<(Address, Withheld), String> {
        let id = name.account_id();
        let hosted = |copy: &Replica| copy.hosted(&id).ok_or_else(|| self.not_home(name));
        let ((endpoint, _), key) = self.with_secret(&id, hosted)?;
        Ok((endpoint.address, key))
    }

    /// Where the Endpoint `name` listens on this computer's loopback, for a
    /// connection carried to it from another computer: only one this
    /// machine is home to is carried, and never to a network address,
    /// which a Session anywhere reaches itself.
    pub(crate) fn carried(&self, name: &EndpointName) -> Result<Address, String> {
        let (endpoint, _) = self.copy().hosted(&name.account_id()).ok_or_else(|| self.not_home(name))?;
        if !endpoint.address.is_loopback() {
            return Err(format!(
                "{name} listens at {}, a network address, which Sessions on other computers reach themselves: nothing is carried.",
                endpoint.address
            ));
        }
        Ok(endpoint.address)
    }

    fn not_home(&self, name: &EndpointName) -> String {
        format!("{name} is no self-hosted server {} is home to.", self.machine)
    }


    /// Forget each removal older than a token's life at `now_ms`: whether
    /// any was.
    fn prune(&self, now_ms: i64) -> bool {
        let mut copy = self.copy();
        let mut next = Replica::clone(&copy);
        let pruned = next.set.prune(now_ms);
        if pruned {
            self.note(&mut copy, next);
        }
        pruned
    }

    /// The expiry warnings due at `now_ms`, each given once: the nearest
    /// threshold crossed, the further ones it passed with it kept as given.
    fn due(&self, now_ms: i64) -> Vec<ServerMessage> {
        let mut copy = self.copy();
        let mut next = Replica::clone(&copy);
        let Replica { set, warned, .. } = &mut next;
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
            self.note(&mut copy, next);
        }
        due
    }

    fn token_path(&self, id: &AccountId) -> PathBuf {
        self.dir.join(format!("{}.token", id.as_str()))
    }

    /// Hand over `id`'s token, for the credential store or its file.
    fn keep(&self, id: &AccountId, token: &Withheld) -> io::Result<Receipt> {
        let (system, id, token) = (matches!(self.vault, Vault::System), id.clone(), token.clone());
        let path = self.token_path(&id);
        let keep = move |_| {
            let stored = system
                && keyring::Entry::new(SERVICE, id.as_str())
                    .and_then(|entry| entry.set_password(token.reveal()))
                    .is_ok();
            Ok(match stored {
                true => Change::Remove,
                false => Change::Private(token.reveal().as_bytes().to_vec()),
            })
        };
        self.documents.promise(path, Change::Edit(Box::new(keep)), Vec::new())
    }

    /// `id`'s token, once what was handed over of it is kept.
    fn read(&self, id: &AccountId) -> Option<Withheld> {
        let file = self.documents.read(&self.token_path(id)).ok().flatten();
        if matches!(self.vault, Vault::System) {
            let read = keyring::Entry::new(SERVICE, id.as_str()).and_then(|entry| entry.get_password());
            if let Ok(token) = read {
                return Some(Withheld::new(token));
            }
        }
        let token = String::from_utf8(file?).ok()?;
        Some(Withheld::new(token.trim()))
    }

    /// Delete `id`'s token once `after` is saved.
    fn forget(&self, id: &AccountId, after: Receipt) -> io::Result<Receipt> {
        let (system, id) = (matches!(self.vault, Vault::System), id.clone());
        let path = self.token_path(&id);
        let forget = move |_| {
            if system {
                let _ = keyring::Entry::new(SERVICE, id.as_str()).and_then(|entry| entry.delete_credential());
            }
            Ok(Change::Remove)
        };
        self.documents.promise(path, Change::Edit(Box::new(forget)), vec![after])
    }

    /// This machine's copy as `held_accounts` tells a window it.
    fn message(&self, now_ms: i64) -> ServerMessage {
        let accounts = self.list(now_ms);
        let copy = self.copy();
        ServerMessage::HeldAccounts {
            accounts,
            active: copy.set.active().into(),
            removed: Some(copy.set.removed_wire()),
            endpoints: copy.endpoints_shown(),
        }
    }
}

impl Accounts {
    /// Why nothing starts here on the account `id`, when this machine
    /// does not hold it: in words that name it and the machine.
    pub(super) fn lacks(&self, id: &AccountId) -> Option<String> {
        self.copy().set.held(id).is_none().then(|| self.lacking(id))
    }

    fn lacking(&self, id: &AccountId) -> String {
        format!(
            "This Thread runs on {}, which {} does not hold, so it did not start: it never runs on another account in its place.",
            id.as_str(),
            self.machine
        )
    }
}

impl Credentials for Accounts {
    fn backing(&self, id: &AccountId) -> Result<Backing, String> {
        let held = |copy: &Replica| copy.set.held(id).cloned().ok_or_else(|| self.lacking(id));
        let (held, secret) = self.with_secret(id, held)?;
        Ok(match held {
            Held::Endpoint(endpoint) => Backing::Endpoint {
                name: EndpointName::parse(id.as_str())?,
                address: endpoint.address,
                key: secret,
                context: endpoint.context,
            },
            Held::Token(_) => Backing::Token(secret),
        })
    }
}

/// What an Endpoint is asked for: a new one, one held asked again, or one
/// this machine is home to changed.
enum Asking {
    New {
        endpoint: Endpoint,
        key: Withheld,
        hosting: Hosting,
    },
    /// Its record when it was asked for again.
    Again { from: Record },
    /// Its record when it was changed, and what replaces it: a key of none
    /// keeps the key it has.
    Edit {
        from: Record,
        endpoint: Endpoint,
        key: Option<Withheld>,
        hosting: Hosting,
    },
}

impl Asking {
    /// Ask `name` what it serves and keep it, at `now_ms` or just after the
    /// record it replaces, whichever is later: its record as a window is
    /// shown it, or why not.
    fn keep(self, held: &Accounts, name: &EndpointName, now_ms: i64) -> Result<WireHeldEndpoint, Unanswered> {
        let id = name.account_id();
        let kept_key = || {
            held.read(&id).ok_or_else(|| {
                Unanswered::Refused(format!(
                    "The key of {name} on {} could not be read. Unlock its credential store, or add it again.",
                    held.machine
                ))
            })
        };
        let no_server = || Unanswered::Refused(format!("{name} is no self-hosted server."));
        let (endpoint, key) = match &self {
            Asking::New { endpoint, key, .. } => (endpoint.clone(), key.clone()),
            Asking::Again { from } => {
                let endpoint = from.held.as_ref().and_then(Held::endpoint).cloned().ok_or_else(no_server)?;
                (endpoint, kept_key()?)
            }
            Asking::Edit { endpoint, key, .. } => (endpoint.clone(), key.clone().map_or_else(kept_key, Ok)?),
        };
        let (models, reported) = match (ferrite_engine::providers::endpoint::models(name, &endpoint.address, &key), &self) {
            // A server its home starts may be off while it is changed: its
            // list, and what it said of itself, stand until it is asked again.
            (Err(Unanswered::NotReached(_)), Asking::Edit { hosting, .. }) if hosting.start().is_some() => (endpoint.models.clone(), None),
            // No other computer is asked to add one at this computer's own
            // address: say so.
            (Err(Unanswered::NotReached(why)), Asking::New { .. }) if endpoint.address.whose() == Whose::Here => {
                let machine = &held.machine;
                return Err(Unanswered::NotReached(format!(
                    "{why} That address is {machine}'s own, so {name} is added on {machine} alone."
                )));
            }
            (asked, _) => {
                let listed = asked?;
                let reported = ferrite_engine::providers::endpoint::reported(&endpoint.address, &key, &listed);
                (listed.into_iter().map(|model| model.id).collect(), Some(reported))
            }
        };
        if let Asking::New { hosting, .. } | Asking::Edit { hosting, .. } = &self {
            if hosting.unloads_after().is_some() {
                unloadable(name, reported.unwrap_or_default())?;
            }
        }
        let replaced = match &self {
            Asking::New { .. } => held.copy().set.record(&id).map(|record| record.changed_ms),
            Asking::Again { from } | Asking::Edit { from, .. } => Some(from.changed_ms),
        };
        if let Asking::Again { from } = &self {
            if from.held.as_ref().and_then(Held::endpoint).is_some_and(|kept| kept.models == models) {
                let standing = held.copy().set.record(&id).cloned();
                return match standing.filter(|standing| standing == from) {
                    Some(record) => {
                        held.report(&id, reported);
                        held.shown(&record).ok_or_else(no_server)
                    }
                    None => Err(Unanswered::Refused(changed_meanwhile(name))),
                };
            }
        }
        let record = Record {
            id: id.clone(),
            // A clock behind the record's own stamp would lose the change.
            changed_ms: replaced.map_or(now_ms, |replaced| now_ms.max(replaced + 1)),
            held: Some(Held::Endpoint(Endpoint { models, ..endpoint })),
        };
        let standing = |standing: Option<&Record>| match (&self, standing) {
            (Asking::New { .. }, Some(Record { held: Some(_), .. })) => Err(format!(
                "{name} is held already: give the server another name, or remove {name} first."
            )),
            (Asking::New { .. }, _) => Ok(()),
            (Asking::Again { from } | Asking::Edit { from, .. }, standing) if standing == Some(from) => Ok(()),
            (Asking::Again { .. } | Asking::Edit { .. }, _) => Err(changed_meanwhile(name)),
        };
        let hosting = match &self {
            Asking::New { hosting, .. } | Asking::Edit { hosting, .. } => Some(hosting.clone()),
            Asking::Again { .. } => None,
        };
        let kept = held
            .put(record.clone(), &key, By::Here { standing: &standing, hosting })
            .map_err(|error| Unanswered::Refused(error.to_string()))?;
        if !kept {
            return Err(Unanswered::Refused(changed_meanwhile(name)));
        }
        held.report(&id, reported);
        held.shown(&record).ok_or_else(no_server)
    }
}

/// Who changes a record, which decides what may change.
enum By<'a> {
    /// A window carrying another machine's copy. It never creates or
    /// changes an Endpoint this machine is home to: a record homed here is
    /// the home's own, changed only by its own add, change and refresh.
    Sync,
    /// This Server: kept if `standing` accepts the record here of its id,
    /// read in the same breath, and with `hosting` when given.
    Here {
        standing: &'a dyn Fn(Option<&Record>) -> Result<(), String>,
        hosting: Option<Hosting>,
    },
}

impl By<'static> {
    /// This Server's own change of a record whatever stands.
    fn here() -> Self {
        fn anything(_: Option<&Record>) -> Result<(), String> {
            Ok(())
        }
        By::Here {
            standing: &anything,
            hosting: None,
        }
    }
}

/// Whether Ferrite can have `name` unload its models, as it just
/// `reported`; or why its GPU cannot be freed so, in words.
fn unloadable(name: &EndpointName, reported: Reported) -> Result<(), Unanswered> {
    let refused = |why: String| Unanswered::Refused(format!("{why} Give it start and stop commands instead, or none."));
    match reported {
        Reported { unloads: true, .. } => Ok(()),
        Reported { kind: None, .. } => Err(refused(format!(
            "{name} is no server Ferrite knows, so it cannot have it unload its models."
        ))),
        Reported { kind: Some(kind), .. } => Err(refused(format!(
            "{name} runs {kind}, which Ferrite cannot have unload its models."
        ))),
    }
}

/// Why the Endpoint `name` is neither asked again nor changed here.
fn homed_elsewhere(name: &str) -> String {
    format!("{name} was added on another computer, its home: ask it again or change it there.")
}

/// Why an Endpoint asked again was not kept: its record moved meanwhile.
fn changed_meanwhile(name: &EndpointName) -> String {
    format!("{name} was changed or removed while it was asked, so nothing was kept: ask again.")
}

/// An Endpoint's key as it is kept: trimmed, and the word `none` for a
/// server that takes no key, so the CLI never sends its own sign-in there.
fn endpoint_key(typed: Option<&Withheld>) -> Withheld {
    match typed.map(|key| key.reveal().trim()).filter(|key| !key.is_empty()) {
        Some(key) => Withheld::new(key),
        None => Withheld::new("none"),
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
                    endpoints: copy.endpoints_shown(),
                }))
            }
            AccountsStep::Start { name } => {
                let name = name.as_deref().map(str::trim).filter(|name| !name.is_empty());
                self.start_adding(client, request, Makes::New { name: name.map(str::to_owned) });
                return;
            }
            AccountsStep::Renew { id } => {
                let refused = match self.held.copy().held(id, &self.held.machine) {
                    Ok(held) if held.endpoint().is_some() => Some(endpoint_refused(id)),
                    Ok(_) => None,
                    Err(refusal) => Some(refusal),
                };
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
                                held.put(record, &token, By::here())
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
            AccountsStep::Take { id } => {
                let (held, id) = (Arc::clone(&self.held), id.clone());
                self.read_off_pump(client, request, move || {
                    held.take(&id).map(|token| Some(Done::AccountToken { id, token })).map_err(failed)
                });
                return;
            }
            AccountsStep::Put {
                id,
                provider,
                label,
                made_ms,
                token,
                changed_ms,
                endpoint,
            } => {
                let (held, token) = match endpoint {
                    None => (
                        Ok(Held::Token(Token {
                            provider: *provider,
                            label: label.clone(),
                            made_ms: *made_ms,
                        })),
                        token.clone(),
                    ),
                    Some(endpoint) => (endpoint.to_core(*made_ms).map(Held::Endpoint), endpoint_key(Some(token))),
                };
                let put = held.map_err(io::Error::other).and_then(|held| {
                    let record = Record {
                        id: id.clone(),
                        changed_ms: changed_ms.unwrap_or(now_ms),
                        held: Some(held),
                    };
                    self.held.promise_put(record, &token, By::Sync)
                });
                self.reply_accounts(client, request, put, |_| {});
                return;
            }
            AccountsStep::Remove { id, changed_ms } => {
                let removed = self.held.promise_remove(id, changed_ms.unwrap_or(now_ms), changed_ms.is_none());
                let account = Account::Held(id.clone());
                self.reply_accounts(client, request, removed, move |server| server.engine.end_account_sessions(&account));
                return;
            }
            AccountsStep::Activate {
                provider,
                account,
                set_ms,
            } => match Account::try_from(account) {
                Ok(account) => {
                    let activated = self.held.activate(*provider, account, set_ms.unwrap_or(now_ms), set_ms.is_none());
                    self.reply_accounts(client, request, activated, |_| {});
                    return;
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
                let changed = self.engine.refresh_usage(held.chain(cli));
                Ok(Some(Done::Changed { changed }))
            }
            AccountsStep::Whose { address } => match Address::parse(address) {
                Ok(address) => {
                    // Off the pump: a name may take a while to resolve.
                    let answer = self.answer_later(client, request);
                    let told = std::thread::Builder::new()
                        .name("ferrite-endpoint".into())
                        .spawn(move || answer(Ok(Some(Done::Whose { whose: address.whose() }))));
                    if let Err(error) = told {
                        ferrite_core::log!("server: whose an address is could not be told: {error}");
                    }
                    return;
                }
                Err(refusal) => Err(failed(refusal)),
            },
            AccountsStep::Find => {
                // Off the pump: each port is asked, for up to seconds.
                let answer = self.answer_later(client, request);
                let finding = std::thread::Builder::new()
                    .name("ferrite-endpoint".into())
                    .spawn(move || answer(Ok(Some(Done::ServersFound { servers: ferrite_engine::providers::endpoint::found::find() }))));
                if let Err(error) = finding {
                    ferrite_core::log!("server: the model servers here could not be found: {error}");
                }
                return;
            }
            AccountsStep::Connect {
                name,
                address,
                key,
                context,
                hosting,
            } => match self.connecting(name, address, key.as_ref(), *context, hosting.as_ref(), now_ms) {
                Ok((name, asking)) => {
                    self.ask_endpoint(client, request, name.account_id(), asking);
                    return;
                }
                Err(refusal) => Err(failed(refusal)),
            },
            AccountsStep::Edit {
                id,
                address,
                key,
                context,
                hosting,
            } => match self.editing(id, address, key.as_ref(), *context, hosting) {
                Ok(asking) => {
                    self.ask_endpoint(client, request, id.clone(), asking);
                    return;
                }
                Err(refusal) => Err(failed(refusal)),
            },
            AccountsStep::Refresh { id } => {
                let copy = self.held.copy();
                let standing = copy.held(id, &self.held.machine).map(|held| held.endpoint().map(|endpoint| endpoint.home == copy.home));
                let record = copy.set.record(id).cloned();
                drop(copy);
                match (standing, record) {
                    (Ok(Some(true)), Some(from)) => {
                        self.ask_endpoint(client, request, id.clone(), Asking::Again { from });
                        return;
                    }
                    (Ok(Some(false)), _) => Err(failed(homed_elsewhere(id.as_str()))),
                    (Err(refusal), _) => Err(failed(refusal)),
                    _ => Err(failed(format!("{} is no self-hosted server.", id.as_str()))),
                }
            }
            AccountsStep::Unknown => Err(WireError {
                code: ErrorCode::Unsupported,
                message: "this server does not know that accounts step".into(),
            }),
        };
        self.reply(client, request, replied);
    }

    /// Answer a change of the copy once it is saved: then `changed` runs,
    /// the Threads follow it and every window is told.
    fn reply_accounts(
        &mut self,
        client: ClientId,
        request: u64,
        change: io::Result<Option<Receipt>>,
        changed: impl FnOnce(&mut Self) + 'static,
    ) {
        let saving = match change {
            Ok(Some(saving)) => saving,
            unchanged => {
                let reply = unchanged.map(|_| Some(Done::Changed { changed: false })).map_err(failed);
                return self.reply(client, request, reply);
            }
        };
        self.once_saved(vec![saving], move |server, saved| {
            if saved.is_ok() {
                changed(server);
                server.accounts_changed();
            }
            let reply = saved.map(|()| Some(Done::Changed { changed: true })).map_err(failed);
            server.reply(client, request, reply);
        });
    }

    /// What the operator typed, made a new Endpoint homed here to ask.
    /// Refused when any part is none, or the name is held already.
    fn connecting(
        &self,
        name: &str,
        address: &str,
        key: Option<&Withheld>,
        context: Option<u32>,
        hosting: Option<&WireHosting>,
        now_ms: i64,
    ) -> Result<(EndpointName, Asking), String> {
        let name = EndpointName::slug(name)?;
        let address = Address::parse(address)?;
        let hosting = hosting.map(WireHosting::to_core).transpose()?.unwrap_or_default();
        let copy = self.held.copy();
        if let Some(Record { held: Some(_), .. }) = copy.set.record(&name.account_id()) {
            return Err(format!("{name} is held already: give the server another name, or remove {name} first."));
        }
        let asking = Asking::New {
            endpoint: Endpoint {
                address,
                models: Vec::new(),
                context,
                made_ms: now_ms,
                home: copy.home.clone(),
            },
            key: endpoint_key(key),
            hosting,
        };
        Ok((name, asking))
    }

    /// What the operator typed, made a change to ask of the Endpoint `id`
    /// this machine is home to: every part as given, a blank key keeping
    /// its key. Refused for one homed elsewhere, or no Endpoint.
    fn editing(
        &self,
        id: &AccountId,
        address: &str,
        key: Option<&Withheld>,
        context: Option<u32>,
        hosting: &WireHosting,
    ) -> Result<Asking, String> {
        let address = Address::parse(address)?;
        let hosting = hosting.to_core()?;
        let copy = self.held.copy();
        let from = copy.set.record(id).cloned();
        match from.as_ref().and_then(|from| from.held.as_ref()).and_then(Held::endpoint) {
            Some(held) if held.home != copy.home => Err(homed_elsewhere(id.as_str())),
            Some(held) => Ok(Asking::Edit {
                endpoint: Endpoint {
                    address,
                    models: held.models.clone(),
                    context,
                    made_ms: held.made_ms,
                    home: copy.home.clone(),
                },
                key: key.filter(|key| !key.reveal().trim().is_empty()).map(|key| endpoint_key(Some(key))),
                hosting,
                from: from.clone().expect("an Endpoint's record"),
            }),
            None => Err(format!("{} is no self-hosted server.", id.as_str())),
        }
    }

    /// Off the pump, ask the Endpoint `id` what it serves, and keep it
    /// with that list, a change of its record only when the list is new.
    /// What was asked is kept only if the record here is still the one it
    /// was asked from: a removal, or another add of the name, made while
    /// it was asked wins. Replied `endpoint`, or why not, in words.
    fn ask_endpoint(&self, client: ClientId, request: u64, id: AccountId, asking: Asking) {
        let held = Arc::clone(&self.held);
        let clock = Arc::clone(&self.clock);
        let answer = self.answer_later(client, request);
        let asked = std::thread::Builder::new().name("ferrite-endpoint".into()).spawn(move || {
            let kept = EndpointName::parse(id.as_str())
                .map_err(Unanswered::Refused)
                .and_then(|name| asking.keep(&held, &name, clock()));
            answer(kept.map(|endpoint| Some(Done::Endpoint { endpoint })).map_err(|unanswered| match unanswered {
                Unanswered::NotReached(why) => WireError {
                    code: ErrorCode::Unreached,
                    message: why,
                },
                Unanswered::Refused(why) => failed(why),
            }));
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

    /// This machine's copy of the accounts, as a window is told it, with
    /// where each server this machine rests stands toward its rest.
    pub(super) fn held_now(&self) -> ServerMessage {
        let now_ms = (self.clock)();
        let mut held = self.held.message(now_ms);
        if let ServerMessage::HeldAccounts { endpoints, .. } = &mut held {
            let now = self.places.now();
            for endpoint in endpoints {
                let standing = EndpointName::parse(endpoint.id.as_str()).ok().and_then(|name| self.resting.get(&name).copied());
                endpoint.resting = standing.map(|standing| standing.told(now, now_ms));
            }
        }
        held
    }

    /// Tell every window where each server this machine rests stands, when
    /// that moved since they were last told: the moment a rest is due,
    /// never a countdown.
    pub(super) fn tell_resting(&mut self) {
        let standing = self.places.standing();
        if standing != self.resting {
            self.resting = standing;
            self.tell_held_accounts();
        }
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

    /// The copy in `settings`, saved by the lanes of a Store beside it.
    fn open(settings: &Path, vault: Vault, home: ServerId) -> Accounts {
        let store = ferrite_engine::store::Store::open(settings.join("threads")).unwrap();
        Accounts::open(store.documents(), settings, vault, home)
    }

    impl Accounts {
        fn remove(&self, id: &AccountId, changed_ms: i64, asked: bool) -> io::Result<bool> {
            match self.promise_remove(id, changed_ms, asked)? {
                Some(saved) => saved.wait().map(|()| true).map_err(io::Error::other),
                None => Ok(false),
            }
        }
    }

    /// The Server these tests' accounts are kept by.
    fn here() -> ServerId {
        ServerId::new("0123456789abcdef0123456789abcdef")
    }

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
        let held = open(&settings, Vault::Files, here());
        held.put(record("work", 0), &token, By::here()).unwrap();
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

        let reopened = open(&settings, Vault::Files, here());
        assert_eq!(days(reopened.due(expires - 12 * DAY_MS)), Vec::<u16>::new(), "a restart repeats none");
        assert_eq!(days(reopened.due(expires - 2 * DAY_MS)), [3]);
        assert_eq!(days(reopened.due(expires - DAY_MS)), Vec::<u16>::new());
        assert_eq!(days(reopened.due(expires + 1)), Vec::<u16>::new());
        assert_eq!(reopened.list(expires + 1)[0].status, WireHeldStatus::Expired);

        reopened.put(record("work", 0), &token, By::here()).unwrap();
        assert_eq!(days(reopened.due(expires - DAY_MS)), Vec::<u16>::new(), "the same token again");
        reopened.put(record("work", DAY_MS), &token, By::here()).unwrap();
        assert_eq!(days(reopened.due(expires + DAY_MS - 13 * DAY_MS)), [14], "a renewed one");
    }

    /// Two thresholds crossed at once are one warning, the nearer.
    #[test]
    fn a_late_look_gives_the_nearest_warning_alone() {
        let settings = crate::tests::scratch("held-late");
        let held = open(&settings, Vault::Files, here());
        held.put(record("work", 0), &Withheld::new("not-a-real-token"), By::here()).unwrap();
        let due = held.due(TOKEN_LIFETIME_MS - DAY_MS);
        assert!(matches!(due.as_slice(), [ServerMessage::AccountExpiring { days: 3, .. }]), "{due:?}");
        assert!(held.due(TOKEN_LIFETIME_MS - DAY_MS / 2).is_empty());
    }

    /// A start on an account this machine lacks names the account and the
    /// machine; one it holds gets its token.
    #[test]
    fn a_missing_account_is_named_with_its_machine() {
        let settings = crate::tests::scratch("held-missing");
        let held = open(&settings, Vault::Files, here());
        held.put(record("work", 0), &Withheld::new("not-a-real-token"), By::here()).unwrap();
        let Ok(Backing::Token(token)) = held.backing(&AccountId::new("work")) else {
            panic!("work's token");
        };
        assert_eq!(token.reveal(), "not-a-real-token");
        let error = held.backing(&AccountId::new("home")).unwrap_err();
        assert!(error.contains("home") && error.contains(&held.machine), "{error}");
        assert!(held.put(record("../escape", 0), &Withheld::new("x"), By::here()).is_err(), "an id no file may be named for");
    }

    fn gpu() -> EndpointName {
        EndpointName::parse("gpu").unwrap()
    }

    /// A model server that lists what it serves once `release` lets it.
    fn held_back() -> (Address, std::sync::mpsc::Sender<()>) {
        let (release, released) = std::sync::mpsc::channel::<()>();
        let released = Mutex::new(released);
        let (address, _heads) = ferrite_engine::providers::endpoint::testing::routes(move |path| match path {
            "/v1/models" => {
                let _ = released.lock().unwrap().recv();
                (200, r#"{"data":[{"id":"qwen4"},{"id":"coder"}]}"#.into())
            }
            // What tells its kind is answered at once: it is none.
            _ => (404, "{}".into()),
        });
        (address, release)
    }

    /// An Endpoint removed while it is asked again stays removed, key and
    /// all; one added twice at once is held once, the second refused.
    #[test]
    fn an_endpoint_changed_while_it_is_asked_keeps_the_change() {
        let settings = crate::tests::scratch("held-endpoint-race");
        let held = Arc::new(open(&settings, Vault::Files, here()));
        let (address, release) = held_back();
        let new = |made_ms| Asking::New {
            endpoint: Endpoint {
                address: address.clone(),
                models: Vec::new(),
                context: None,
                made_ms,
                home: here(),
            },
            key: Withheld::new("not-a-real-key"),
            hosting: Hosting::default(),
        };
        release.send(()).unwrap();
        assert!(new(1).keep(&held, &gpu(), 10).is_ok());

        let from = held.copy().set.record(&gpu().account_id()).cloned().unwrap();
        let asking = {
            let held = Arc::clone(&held);
            std::thread::spawn(move || Asking::Again { from }.keep(&held, &gpu(), 30))
        };
        assert!(held.remove(&gpu().account_id(), 20, true).unwrap());
        release.send(()).unwrap();
        // Removed before its key was read, or after: never kept.
        assert!(asking.join().unwrap().is_err());
        assert!(held.copy().set.held(&gpu().account_id()).is_none(), "the removal stands");
        assert!(held.take(&gpu().account_id()).is_err(), "and its key is gone");

        let first = {
            let held = Arc::clone(&held);
            let asking = new(2);
            std::thread::spawn(move || asking.keep(&held, &gpu(), 40))
        };
        let second = {
            let held = Arc::clone(&held);
            let asking = new(3);
            std::thread::spawn(move || asking.keep(&held, &gpu(), 41))
        };
        release.send(()).unwrap();
        release.send(()).unwrap();
        let answers = [first.join().unwrap(), second.join().unwrap()];
        assert_eq!(answers.iter().filter(|answer| answer.is_ok()).count(), 1, "{answers:?}");
        assert!(answers.iter().any(|answer| answer.as_ref().is_err_and(|refusal| refusal.to_string().contains("held already"))));
    }

    /// An Endpoint homed at `home`, changed at `changed_ms`.
    fn homed(home: ServerId, changed_ms: i64) -> Record {
        homed_at(home, changed_ms, &Address::parse("http://127.0.0.1:9").unwrap())
    }

    /// The same, at `address`.
    fn homed_at(home: ServerId, changed_ms: i64, address: &Address) -> Record {
        Record {
            id: gpu().account_id(),
            changed_ms,
            held: Some(Held::Endpoint(Endpoint {
                address: address.clone(),
                models: vec!["qwen4".into()],
                context: None,
                made_ms: 1,
                home,
            })),
        }
    }

    /// This Server's own add of `record`, hosted as `hosting` says.
    fn hosted(held: &Accounts, record: Record, hosting: &Hosting) -> io::Result<bool> {
        let by = By::Here {
            standing: &|_| Ok(()),
            hosting: Some(hosting.clone()),
        };
        held.put(record, &Withheld::new("not-a-real-key"), by)
    }

    /// How an Endpoint is hosted is kept by its home alone, across a
    /// reopen, and listed only there; it goes when the record is removed.
    /// An Endpoint the file names no home for is skipped, and the rest of
    /// the file still read.
    #[test]
    fn hosting_is_kept_by_its_home_alone() {
        let settings = crate::tests::scratch("held-hosting");
        let held = open(&settings, Vault::Files, here());
        let hosting = Hosting::parse(Some(2), Some("qwen4 start"), Some("qwen4 stop"), Some(15)).unwrap();
        let key = Withheld::new("not-a-real-key");
        assert!(hosted(&held, homed(here(), 10), &hosting).unwrap());
        let reopened = open(&settings, Vault::Files, here());
        assert_eq!(reopened.hosting(&gpu()).unwrap(), hosting);
        let ServerMessage::HeldAccounts { endpoints, .. } = reopened.message(0) else {
            panic!("the message lists the accounts");
        };
        assert_eq!(endpoints[0].hosting, Some(WireHosting::from(&hosting)));

        let elsewhere = open(&crate::tests::scratch("held-hosting-elsewhere"), Vault::Files, ServerId::new("fedcba9876543210fedcba9876543210"));
        elsewhere.put(homed(here(), 10), &key, By::Sync).unwrap();
        let ServerMessage::HeldAccounts { endpoints, .. } = elsewhere.message(0) else {
            panic!("the message lists the accounts");
        };
        assert_eq!(endpoints[0].hosting, None, "listed only by its home");
        assert!(elsewhere.hosting(&gpu()).unwrap_err().contains("is no self-hosted server"));
        assert!(elsewhere.reach(&gpu()).is_err());

        assert!(reopened.remove(&gpu().account_id(), 40, true).unwrap());
        assert!(reopened.copy().hosting.is_empty(), "removed with its record");

        let file = settings.join("accounts").join("accounts.json");
        let mut kept: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        kept["endpoints"] = serde_json::json!([{
            "id": "gpu", "address": "http://127.0.0.1:9", "models": [], "made_ms": 1, "changed_ms": 50,
        }]);
        std::fs::write(&file, serde_json::to_vec(&kept).unwrap()).unwrap();
        let read = open(&settings, Vault::Files, here());
        assert!(read.copy().set.held(&gpu().account_id()).is_none(), "an Endpoint with no home is skipped");
    }

    /// A put carried from another machine never creates an Endpoint homed
    /// here, nor changes one, however late it says it is: its address, its
    /// home and its hosting stay the home's. A removal carried from another
    /// machine still removes one, and how it was hosted with it.
    #[test]
    fn a_synced_put_never_touches_an_endpoint_homed_here() {
        let held = open(&crate::tests::scratch("held-synced"), Vault::Files, here());
        let key = Withheld::new("not-a-real-key");
        let elsewhere = Address::parse("http://127.0.0.1:22").unwrap();
        let refused = held.put(homed_at(here(), 10, &elsewhere), &key, By::Sync).unwrap_err().to_string();
        assert!(refused.contains("its home, which alone changes it"), "{refused}");
        assert!(held.copy().set.record(&gpu().account_id()).is_none(), "none created");

        let hosting = Hosting::parse(Some(1), Some("qwen4 start"), None, None).unwrap();
        assert!(hosted(&held, homed(here(), 10), &hosting).unwrap());
        let other = ServerId::new("fedcba9876543210fedcba9876543210");
        for later in [homed_at(here(), 99, &elsewhere), homed(other, 99)] {
            assert!(held.put(later, &key, By::Sync).is_err());
            assert_eq!(held.copy().set.record(&gpu().account_id()), Some(&homed(here(), 10)), "unchanged");
            assert_eq!(held.hosting(&gpu()).unwrap(), hosting);
        }
        assert!(!held.put(homed(here(), 10), &key, By::Sync).unwrap(), "its own record again changes nothing");

        assert!(held.remove(&gpu().account_id(), 20, false).unwrap());
        assert!(held.copy().set.held(&gpu().account_id()).is_none());
        assert!(held.copy().hosting.is_empty(), "removed with its record");
    }

    /// A change asked on a computer whose clock is behind the record's
    /// stamp is stamped after it and kept, hosting and all, and so is a
    /// removal; a refresh that finds nothing new shows how the server is
    /// hosted.
    #[test]
    fn a_change_is_kept_whatever_the_clock_says() {
        let held = open(&crate::tests::scratch("held-behind"), Vault::Files, here());
        let (address, _heads) = ferrite_engine::providers::endpoint::testing::stub(200, r#"{"data":[{"id":"qwen4"}]}"#);
        let before = Hosting::parse(Some(1), None, None, None).unwrap();
        assert!(hosted(&held, homed_at(here(), 1_000, &address), &before).unwrap());
        let from = held.copy().set.record(&gpu().account_id()).cloned().unwrap();
        let after = Hosting::parse(Some(3), Some("qwen4 start"), None, None).unwrap();
        let change = Asking::Edit {
            from: from.clone(),
            endpoint: from.held.as_ref().and_then(Held::endpoint).cloned().unwrap(),
            key: None,
            hosting: after.clone(),
        };
        let shown = change.keep(&held, &gpu(), 10).unwrap();
        assert_eq!(shown.hosting, Some(WireHosting::from(&after)));
        assert_eq!(held.hosting(&gpu()).unwrap(), after, "kept, not only said");
        assert_eq!(held.copy().set.record(&gpu().account_id()).unwrap().changed_ms, 1_001);

        let from = held.copy().set.record(&gpu().account_id()).cloned().unwrap();
        let refreshed = Asking::Again { from }.keep(&held, &gpu(), 10).unwrap();
        assert_eq!(refreshed.hosting, Some(WireHosting::from(&after)), "a refresh with nothing new shows its hosting");

        assert!(held.remove(&gpu().account_id(), 10, true).unwrap(), "a removal asked then removes it");
        assert!(held.copy().set.held(&gpu().account_id()).is_none());
        assert!(held.hosting(&gpu()).is_err(), "and how it was hosted");
    }

    /// A llama.cpp server serving `models`, as `/v1/models` lists them,
    /// that says in `/props` it serves one request at a time.
    fn one_slot_serving(models: &'static str) -> Address {
        let (address, _heads) = ferrite_engine::providers::endpoint::testing::headed("server: llama.cpp", move |path| match path {
            "/props" => (200, r#"{"total_slots":1}"#.into()),
            _ => (200, models.into()),
        });
        address
    }

    /// `gpu` at `address`, added here with nothing typed.
    fn added(held: &Accounts, address: Address) -> WireHeldEndpoint {
        adding(held, address, Hosting::default()).unwrap()
    }

    /// `gpu` at `address`, added here hosted as `hosting` says.
    fn adding(held: &Accounts, address: Address, hosting: Hosting) -> Result<WireHeldEndpoint, Unanswered> {
        let new = Asking::New {
            endpoint: Endpoint {
                address,
                models: Vec::new(),
                context: None,
                made_ms: 1,
                home: here(),
            },
            key: Withheld::new("not-a-real-key"),
            hosting,
        };
        new.keep(held, &gpu(), 10)
    }

    /// Ferrite frees the GPU only of a server whose kind it can have
    /// unload its models; any other is refused in words that say what to
    /// give instead, and nothing is kept.
    #[test]
    fn only_a_server_that_unloads_is_kept_to_free_its_gpu() {
        use ferrite_engine::providers::endpoint::testing::routes;
        let held = open(&crate::tests::scratch("held-unloads"), Vault::Files, here());
        let freed = || Hosting::unloading(None, Some(10)).unwrap();
        let models = r#"{"data":[{"id":"qwen4"}]}"#;
        let (unknown, _) = routes(move |_| (200, models.into()));
        let (lm_studio, _) = routes(move |path| match path {
            "/api/v1/models" => (200, r#"{"models":[{"key":"qwen4","loaded_instances":[]}]}"#.into()),
            _ => (200, models.into()),
        });
        for (address, said) in [(unknown, "is no server Ferrite knows"), (lm_studio, "runs LM Studio, which Ferrite cannot")] {
            let Err(Unanswered::Refused(why)) = adding(&held, address, freed()) else {
                panic!("refused");
            };
            assert!(why.contains(said) && why.ends_with("Give it start and stop commands instead, or none."), "{why}");
            assert!(held.copy().set.held(&gpu().account_id()).is_none(), "nothing kept");
        }
        let (polystrata, _) = routes(move |path| match path {
            "/health" => (200, r#"{"status":"ok","service":"strata"}"#.into()),
            _ => (200, models.into()),
        });
        let kept = adding(&held, polystrata, freed()).unwrap();
        assert_eq!(kept.hosting.and_then(|hosting| hosting.to_core().ok()), Some(freed()));
        assert_eq!(held.kind(&gpu()), Some(Kind::PolyStrata));
    }

    /// What a server says of itself is kept by its home across a reopen,
    /// as a Server's restart reopens it, and listed with it. Slots typed
    /// win over the ones it says; cleared, its own count again.
    #[test]
    fn what_a_server_says_of_itself_outlives_a_restart_and_typed_slots_win() {
        let settings = crate::tests::scratch("held-reported");
        let held = open(&settings, Vault::Files, here());
        added(&held, one_slot_serving(r#"{"data":[{"id":"qwen4","context_length":32768}]}"#));
        let reopened = open(&settings, Vault::Files, here());
        let ServerMessage::HeldAccounts { endpoints, .. } = reopened.message(0) else {
            panic!("the message lists the accounts");
        };
        assert_eq!(endpoints[0].reported, Some(WireReported { kind: Some(Kind::LlamaCpp), context: Some(32_768), slots: Some(1), unloads: false }), "a restart keeps it");
        let slots = || reopened.hosting(&gpu()).unwrap().slots.map(|slots| slots.get());
        assert_eq!(slots(), Some(1), "none typed: its own");

        let edit = |slots: Option<u32>| {
            let from = reopened.copy().set.record(&gpu().account_id()).cloned().unwrap();
            let change = Asking::Edit {
                endpoint: from.held.as_ref().and_then(Held::endpoint).cloned().unwrap(),
                from,
                key: None,
                hosting: Hosting::parse(slots, None, None, None).unwrap(),
            };
            change.keep(&reopened, &gpu(), 20).unwrap()
        };
        edit(Some(3));
        assert_eq!(slots(), Some(3), "typed wins");
        let cleared = edit(None);
        assert_eq!(slots(), Some(1), "cleared: its own again");
        assert_eq!(cleared.hosting, Some(WireHosting::default()), "never kept as typed");
    }

    /// A context window one model reports and another does not is none
    /// for the server: it would be false for the other.
    #[test]
    fn a_context_window_only_some_models_report_is_none() {
        let held = open(&crate::tests::scratch("held-reported-unlike"), Vault::Files, here());
        let shown = added(&held, one_slot_serving(r#"{"data":[{"id":"qwen4","context_length":131072},{"id":"coder"}]}"#));
        assert_eq!(shown.reported, Some(WireReported { kind: Some(Kind::LlamaCpp), context: None, slots: Some(1), unloads: false }));
    }

    /// A removed account keeps a marker and no token, here or on disk; a
    /// put from before the removal neither revives it nor keeps its token,
    /// and a removal from before the record changes nothing.
    #[test]
    fn a_removed_record_holds_no_token() {
        let settings = crate::tests::scratch("held-removed");
        let held = open(&settings, Vault::Files, here());
        let work = AccountId::new("work");
        assert!(held.put(record("work", 10), &Withheld::new("not-a-real-token"), By::here()).unwrap());
        assert!(!held.remove(&work, 9, false).unwrap(), "a removal from before it");
        assert!(held.remove(&work, 20, true).unwrap());
        assert!(!held.remove(&work, 21, true).unwrap(), "the operator removes only what is held");
        assert!(!held.put(record("work", 15), &Withheld::new("not-a-real-token"), By::here()).unwrap());
        assert!(held.take(&work).is_err());
        assert!(held.list(0).is_empty());
        let reopened = open(&settings, Vault::Files, here());
        assert_eq!(reopened.copy().set.record(&work).map(|record| (record.changed_ms, record.held.is_none())), Some((20, true)));
        let on_disk: Vec<_> = std::fs::read_dir(settings.join("accounts"))
            .unwrap()
            .flatten()
            .filter(|entry| std::fs::read_to_string(entry.path()).is_ok_and(|text| text.contains("not-a-real-token")))
            .collect();
        assert!(on_disk.is_empty(), "no file keeps its token");
    }
}

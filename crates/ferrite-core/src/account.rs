//! Whose credential a Session runs on (ADR 0055): an account Ferrite holds
//! a credential for, or the Machine's own CLI sign-in. An account's usage
//! windows, warnings and turns are its own, whichever Thread drew on them.

use serde::{Deserialize, Serialize};

use crate::endpoint::{Endpoint, EndpointName, Served};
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

/// How long a held account's token works: one year, as `claude
/// setup-token` says on its page. The token itself does not say, so its
/// expiry is reckoned from when it was made. A removal older than this is
/// forgotten, as no computer can still hold a token it removed.
pub const TOKEN_LIFETIME_MS: i64 = 365 * 24 * 60 * 60 * 1000;

/// Each provider's active account (ADR 0055): what a Thread that pins
/// none runs on, and when it was set. A provider never set is on `Cli`.
/// It is part of the one set every linked computer holds (`AccountSet`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ActiveAccounts(Vec<Active>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Active {
    provider: Provider,
    account: Account,
    /// When it was set, in milliseconds since the epoch. A file from
    /// before it has none.
    #[serde(default)]
    set_ms: i64,
}

impl Active {
    /// Which of two settings wins: the later, and on the same instant the
    /// greater account, which needs no clock to agree on.
    fn rank(&self) -> (i64, &Account) {
        (self.set_ms, &self.account)
    }
}

impl ActiveAccounts {
    /// `provider`'s active account.
    pub fn of(&self, provider: Provider) -> Account {
        self.get(provider).map_or(Account::Cli, |(account, _)| account.clone())
    }

    /// `provider`'s active account and when it was set; `None` when it was
    /// never set.
    pub fn get(&self, provider: Provider) -> Option<(&Account, i64)> {
        self.0
            .iter()
            .find(|active| active.provider == provider)
            .map(|active| (&active.account, active.set_ms))
    }

    /// Make `account` `provider`'s active one as set at `set_ms`, unless a
    /// later setting stands: whether that changed it.
    pub fn set(&mut self, provider: Provider, account: Account, set_ms: i64) -> bool {
        let new = Active {
            provider,
            account,
            set_ms,
        };
        match self.0.iter_mut().find(|active| active.provider == provider) {
            Some(old) if old.rank() >= new.rank() => false,
            Some(old) => {
                *old = new;
                true
            }
            None => {
                self.0.push(new);
                self.0.sort_by_key(|active| order(active.provider));
                true
            }
        }
    }

    /// Each provider that was set, with its account and when.
    pub fn iter(&self) -> impl Iterator<Item = (Provider, &Account, i64)> {
        self.0.iter().map(|active| (active.provider, &active.account, active.set_ms))
    }
}

/// A provider's place in `Provider::ALL`, which orders a set's entries.
fn order(provider: Provider) -> usize {
    Provider::ALL.iter().position(|each| *each == provider).unwrap_or(usize::MAX)
}

/// One account of the set every linked computer holds, by its id: held,
/// or a marker that it was removed, kept so the removal travels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub id: AccountId,
    /// When it last changed: added, renewed or removed, in milliseconds
    /// since the epoch.
    pub changed_ms: i64,
    /// `None` once removed: a marker has no token, label or provider.
    pub held: Option<Held>,
}

/// What a held account's record says of it: a subscription's token, or a
/// model server the operator hosts. Its secret, the token or the key, is
/// kept beside it, by its id, on each computer that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    Token(Token),
    Endpoint(Endpoint),
}

/// A subscription Ferrite holds a token for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub provider: Provider,
    pub label: AccountLabel,
    /// When its token was made, in milliseconds since the epoch.
    pub made_ms: i64,
}

impl Held {
    /// The provider it runs: an Endpoint is driven by Claude's CLI.
    pub fn provider(&self) -> Provider {
        match self {
            Held::Token(token) => token.provider,
            Held::Endpoint(_) => Provider::Claude,
        }
    }

    /// When its secret was made, in milliseconds since the epoch.
    pub fn made_ms(&self) -> i64 {
        match self {
            Held::Token(token) => token.made_ms,
            Held::Endpoint(endpoint) => endpoint.made_ms,
        }
    }

    pub fn token(&self) -> Option<&Token> {
        match self {
            Held::Token(token) => Some(token),
            Held::Endpoint(_) => None,
        }
    }

    pub fn endpoint(&self) -> Option<&Endpoint> {
        match self {
            Held::Token(_) => None,
            Held::Endpoint(endpoint) => Some(endpoint),
        }
    }
}

/// How a held record compares with another of its id: its kind, then each
/// field in turn.
type HeldRank<'a> = (
    i64,
    usize,
    Option<&'a str>,
    Option<&'a str>,
    Option<(&'a str, &'a [String], Option<u32>, &'a str)>,
);

impl Record {
    /// Which of two records of one id wins: the one changed later, and on
    /// the same instant a removal, then the rest of the record, so both
    /// sides of a merge pick the same one without a clock.
    fn rank(&self) -> (i64, bool, Option<HeldRank<'_>>) {
        let held = self.held.as_ref();
        (
            self.changed_ms,
            held.is_none(),
            held.map(|held| match held {
                Held::Token(token) => {
                    let label = &token.label;
                    (token.made_ms, order(token.provider), label.name.as_deref(), label.plan.as_deref(), None)
                }
                Held::Endpoint(endpoint) => (
                    endpoint.made_ms,
                    order(Provider::Claude),
                    None,
                    None,
                    Some((
                        endpoint.address.as_str(),
                        endpoint.models.as_slice(),
                        endpoint.context,
                        endpoint.home.as_str(),
                    )),
                ),
            }),
        )
    }
}

/// The account a Session of `provider` on `model` runs on: a served model's
/// Endpoint, else the `pin`, else the provider's active account. Every
/// start ends here, so a model and its credential never disagree.
pub fn runs_on(provider: Provider, model: Option<&str>, pin: Option<&Account>, active: &ActiveAccounts) -> Account {
    match Served::of(provider, model) {
        Ok(Some(served)) => served.account(),
        _ => pin.cloned().unwrap_or_else(|| active.of(provider)),
    }
}

/// The accounts every linked computer holds and each provider's active
/// account, as one state (ADR 0055). No computer is its master: each holds
/// a copy, and two copies merge (`merge`) into the same one whichever way
/// round, however often, in whatever grouping.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountSet {
    records: std::collections::BTreeMap<AccountId, Record>,
    active: ActiveAccounts,
}

impl AccountSet {
    /// The record of `id`, held or removed.
    pub fn record(&self, id: &AccountId) -> Option<&Record> {
        self.records.get(id)
    }

    /// Every record, held or removed, by id.
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.records.values()
    }

    /// The held account `id`, unless it is removed or was never here.
    pub fn held(&self, id: &AccountId) -> Option<&Held> {
        self.records.get(id).and_then(|record| record.held.as_ref())
    }

    /// The subscription `id`, unless it is removed, an Endpoint, or was
    /// never here.
    pub fn token(&self, id: &AccountId) -> Option<&Token> {
        self.held(id).and_then(Held::token)
    }

    /// Each Endpoint held, by name.
    pub fn endpoints(&self) -> impl Iterator<Item = (EndpointName, &Endpoint)> {
        self.records.values().filter_map(|record| {
            let endpoint = record.held.as_ref()?.endpoint()?;
            Some((EndpointName::parse(record.id.as_str()).ok()?, endpoint))
        })
    }

    /// Each provider's active account as it was set.
    pub fn active(&self) -> &ActiveAccounts {
        &self.active
    }

    /// Each provider's active account as a Thread runs on it: one that was
    /// removed, or an Endpoint, which is never one (ADR 0056), reads as
    /// `Cli`. One not here yet stays, so a Thread on it fails its start by
    /// name and never runs on another.
    pub fn in_effect(&self) -> ActiveAccounts {
        let mut active = self.active.clone();
        for each in &mut active.0 {
            if let Account::Held(id) = &each.account {
                let record = self.records.get(id);
                if record.is_some_and(|record| record.held.as_ref().is_none_or(|held| held.endpoint().is_some())) {
                    each.account = Account::Cli;
                }
            }
        }
        active
    }

    /// Take `record`, unless this set's record of its id wins over it:
    /// whether it was taken.
    pub fn apply(&mut self, record: Record) -> bool {
        match self.records.get(&record.id) {
            Some(old) if old.rank() >= record.rank() => false,
            _ => {
                self.records.insert(record.id.clone(), record);
                true
            }
        }
    }

    /// Make `account` `provider`'s active one as set at `set_ms`, unless a
    /// later setting stands: whether it changed.
    pub fn activate(&mut self, provider: Provider, account: Account, set_ms: i64) -> bool {
        self.active.set(provider, account, set_ms)
    }

    /// The set two copies make: per id the record that wins, per provider
    /// the setting that wins. No I/O and no clock.
    pub fn merge(&self, other: &Self) -> Self {
        let mut merged = self.clone();
        for record in other.records.values() {
            merged.apply(record.clone());
        }
        for (provider, account, set_ms) in other.active.iter() {
            merged.active.set(provider, account.clone(), set_ms);
        }
        merged
    }

    /// Forget each removal older than a token's life at `now_ms`, unless
    /// an active account names it: whether any was forgotten. A marker
    /// keeps no kind, so an Endpoint's removal goes after a year too: a
    /// computer offline that long that still holds the Endpoint brings it
    /// back, and the operator removes it again.
    pub fn prune(&mut self, now_ms: i64) -> bool {
        let named: Vec<AccountId> = self
            .active
            .iter()
            .filter_map(|(_, account, _)| match account {
                Account::Held(id) => Some(id.clone()),
                Account::Cli => None,
            })
            .collect();
        let before = self.records.len();
        self.records.retain(|id, record| {
            record.held.is_some() || named.contains(id) || now_ms - record.changed_ms <= TOKEN_LIFETIME_MS
        });
        self.records.len() != before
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

    fn held(id: &str, changed_ms: i64, name: &str) -> Record {
        Record {
            id: AccountId::new(id),
            changed_ms,
            held: Some(Held::Token(Token {
                provider: Provider::Claude,
                label: AccountLabel {
                    name: Some(name.into()),
                    plan: None,
                },
                made_ms: changed_ms,
            })),
        }
    }

    fn endpoint(id: &str, changed_ms: i64, address: &str, models: &[&str]) -> Record {
        homed(id, changed_ms, address, models, "s-pc")
    }

    fn homed(id: &str, changed_ms: i64, address: &str, models: &[&str], home: &str) -> Record {
        Record {
            id: AccountId::new(id),
            changed_ms,
            held: Some(Held::Endpoint(Endpoint {
                address: crate::endpoint::Address::parse(address).unwrap(),
                models: models.iter().map(|model| (*model).to_owned()).collect(),
                context: None,
                made_ms: changed_ms,
                home: crate::server::ServerId::new(home),
            })),
        }
    }

    fn removed(id: &str, changed_ms: i64) -> Record {
        Record {
            id: AccountId::new(id),
            changed_ms,
            held: None,
        }
    }

    /// A provider never set is on `Cli`; a later setting wins, `Cli`
    /// included, and an earlier one changes nothing.
    #[test]
    fn a_provider_follows_its_cli_until_a_later_account_is_active() {
        let work = Account::Held(AccountId::new("work"));
        let mut active = ActiveAccounts::default();
        assert_eq!(active.of(Provider::Claude), Account::Cli);
        assert!(active.set(Provider::Claude, work.clone(), 10));
        assert!(!active.set(Provider::Claude, work.clone(), 10), "the same again changes nothing");
        assert!(!active.set(Provider::Claude, Account::Cli, 9), "an earlier setting loses");
        assert_eq!((active.of(Provider::Claude), active.of(Provider::Codex)), (work, Account::Cli));
        assert!(active.set(Provider::Claude, Account::Cli, 11));
        assert_eq!(active.of(Provider::Claude), Account::Cli);
    }

    /// The later of two changes to one account wins, a removal included,
    /// and a removed account's active setting reads as `Cli`.
    #[test]
    fn the_later_change_wins_and_a_removal_outranks_an_older_record() {
        let mut set = AccountSet::default();
        assert!(set.apply(held("work", 10, "a@example.com")));
        assert!(!set.apply(held("work", 9, "b@example.com")), "an older record loses");
        assert!(set.apply(held("work", 11, "b@example.com")), "a renewal wins");
        assert!(set.activate(Provider::Claude, Account::Held(AccountId::new("work")), 12));
        assert!(set.apply(removed("work", 13)));
        assert!(!set.apply(held("work", 12, "a@example.com")), "a removed account does not come back");
        assert_eq!(set.held(&AccountId::new("work")), None);
        assert_eq!(set.in_effect().of(Provider::Claude), Account::Cli);
        assert_eq!(set.active().of(Provider::Claude), Account::Held(AccountId::new("work")));
        assert!(!set.apply(held("work", 13, "c@example.com")), "a removal wins a tie");
    }

    /// A removal is forgotten once older than a token's life, unless an
    /// active account names it.
    #[test]
    fn a_removal_is_forgotten_after_a_tokens_life() {
        let mut set = AccountSet::default();
        set.apply(removed("old", 0));
        set.apply(removed("named", 0));
        set.apply(held("kept", 0, "k@example.com"));
        set.activate(Provider::Claude, Account::Held(AccountId::new("named")), 1);
        assert!(!set.prune(TOKEN_LIFETIME_MS));
        assert!(set.prune(TOKEN_LIFETIME_MS + 1));
        let ids: Vec<&str> = set.records().map(|record| record.id.as_str()).collect();
        assert_eq!(ids, ["kept", "named"]);
    }

    /// A served model runs on its Endpoint whatever is pinned or active; a
    /// plain one on the pin, else the active account. A malformed served
    /// model takes no Endpoint, and its start is refused.
    #[test]
    fn a_served_model_decides_its_account() {
        let work = Account::Held(AccountId::new("work"));
        let gpu = Account::Held(AccountId::new("gpu"));
        let mut active = ActiveAccounts::default();
        active.set(Provider::Claude, work.clone(), 1);
        let pin = Account::Held(AccountId::new("home"));
        assert_eq!(runs_on(Provider::Claude, Some("@gpu/qwen"), Some(&pin), &active), gpu);
        assert_eq!(runs_on(Provider::Claude, Some("@gpu/qwen"), None, &active), gpu);
        assert_eq!(runs_on(Provider::Claude, Some("sonnet"), Some(&pin), &active), pin);
        assert_eq!(runs_on(Provider::Claude, Some("sonnet"), None, &active), work);
        assert_eq!(runs_on(Provider::Claude, None, None, &active), work);
        assert_eq!(runs_on(Provider::Codex, Some("@gpu/qwen"), None, &active), Account::Cli);
        assert_eq!(runs_on(Provider::Claude, Some("@gpu"), None, &active), work);
    }

    /// An Endpoint is a held account that never expires: no removal of it
    /// is pruned while it is held, and `endpoints` lists it by name. It is
    /// never in effect as a provider's active account.
    #[test]
    fn an_endpoint_is_held_beside_the_subscriptions() {
        let mut set = AccountSet::default();
        set.apply(held("work", 0, "w@example.com"));
        set.apply(endpoint("gpu", 0, "http://127.0.0.1:8080", &["qwen"]));
        assert!(!set.prune(10 * TOKEN_LIFETIME_MS));
        let names: Vec<String> = set.endpoints().map(|(name, _)| name.to_string()).collect();
        assert_eq!(names, ["gpu"]);
        assert!(set.token(&AccountId::new("gpu")).is_none());
        assert!(set.token(&AccountId::new("work")).is_some());
        assert_eq!(set.held(&AccountId::new("gpu")).map(Held::provider), Some(Provider::Claude));
        set.activate(Provider::Claude, Account::Held(AccountId::new("gpu")), 1);
        assert_eq!(set.in_effect().of(Provider::Claude), Account::Cli, "an Endpoint carried in as active runs nothing");
    }

    /// A deterministic stream of numbers, so the laws below run over many
    /// states without a dependency.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) % below
        }
    }

    /// A copy of the set as one computer might hold it: a few of four
    /// accounts, subscriptions or Endpoints, added, renewed, refreshed,
    /// homed on one computer or another, or removed, and a few active
    /// settings, with clocks that collide often so ties are exercised, a
    /// subscription and an Endpoint of one id among them.
    fn some_set(lcg: &mut Lcg) -> AccountSet {
        let mut set = AccountSet::default();
        for _ in 0..lcg.next(6) {
            let id = ["work", "home", "spare", "gpu"][lcg.next(4) as usize];
            let at = lcg.next(4) as i64;
            let record = match lcg.next(7) {
                0 => removed(id, at),
                1 => held(id, at, "a@example.com"),
                2 => held(id, at, "b@example.com"),
                3 => endpoint(id, at, "http://127.0.0.1:8080", &["qwen"]),
                4 => endpoint(id, at, "http://127.0.0.1:8080", &["qwen", "coder"]),
                5 => homed(id, at, "http://127.0.0.1:8080", &["qwen"], "s-mac"),
                _ => endpoint(id, at, "http://100.64.0.7:8080", &["qwen"]),
            };
            set.apply(record);
        }
        for _ in 0..lcg.next(3) {
            let provider = [Provider::Claude, Provider::Codex][lcg.next(2) as usize];
            let account = match lcg.next(3) {
                0 => Account::Cli,
                1 => Account::Held(AccountId::new("work")),
                _ => Account::Held(AccountId::new("home")),
            };
            set.activate(provider, account, lcg.next(4) as i64);
        }
        set
    }

    /// Merging is commutative, associative and idempotent, so every
    /// computer that has heard the same copies holds the same set, in
    /// whatever order and grouping they reached it.
    #[test]
    fn merging_is_commutative_associative_and_idempotent() {
        let mut lcg = Lcg(55);
        for _ in 0..2000 {
            let (a, b, c) = (some_set(&mut lcg), some_set(&mut lcg), some_set(&mut lcg));
            assert_eq!(a.merge(&b), b.merge(&a), "commutative: {a:?} {b:?}");
            assert_eq!(a.merge(&b).merge(&c), a.merge(&b.merge(&c)), "associative");
            assert_eq!(a.merge(&a), a, "idempotent");
            assert_eq!(a.merge(&b).merge(&b), a.merge(&b), "a copy heard twice changes nothing");
        }
    }

    /// Four copies folded in every one of their 24 orders make one set.
    #[test]
    fn every_order_of_merging_makes_one_set() {
        let mut lcg = Lcg(7);
        for _ in 0..200 {
            let copies: Vec<AccountSet> = (0..4).map(|_| some_set(&mut lcg)).collect();
            let mut orders = vec![vec![0usize, 1, 2, 3]];
            for _ in 0..23 {
                let mut next = orders.last().unwrap().clone();
                next_permutation(&mut next);
                orders.push(next);
            }
            let folded: Vec<AccountSet> = orders
                .iter()
                .map(|order| order.iter().fold(AccountSet::default(), |set, at| set.merge(&copies[*at])))
                .collect();
            assert!(folded.windows(2).all(|pair| pair[0] == pair[1]), "{copies:?}");
        }
    }

    fn next_permutation(order: &mut [usize]) {
        let Some(at) = (0..order.len() - 1).rev().find(|at| order[*at] < order[at + 1]) else {
            order.reverse();
            return;
        };
        let swap = (at + 1..order.len()).rev().find(|swap| order[*swap] > order[at]).unwrap();
        order.swap(at, swap);
        order[at + 1..].reverse();
    }
}

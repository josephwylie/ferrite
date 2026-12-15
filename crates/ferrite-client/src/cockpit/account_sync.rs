//! One set of accounts on every linked computer (ADR 0055). Each machine's
//! Server holds a copy (`AccountSet`) and none is the master. The window
//! carries changes both ways: it merges the copies of every machine it is
//! connected to, and gives each machine what its copy lacks, a step at a
//! time: a held account's token, taken from a machine that has it and put
//! there (an Endpoint's key likewise, only to a machine whose Server
//! keeps Endpoints); a removal; a later active account. Each step is taken there only
//! if it is later than what is there, so a step repeated or crossing
//! another changes nothing. Once every copy is the merge, nothing is sent.
//! A machine not connected is skipped and catches up when it connects:
//! nothing is queued.
//!
//! The operator's changes are to the whole set, each made on this
//! computer's Server, from which the merge carries it.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::mpsc::{Receiver, TryRecvError};

use ferrite_core::account::{Account, AccountId, AccountSet, Held, Record};
use ferrite_core::endpoint::{Endpoint, EndpointName};
use ferrite_core::protocol::{AccountsStep, Done, WireEndpoint, Withheld};
use ferrite_core::provider::Provider;

use super::{Cockpit, MachineId, ServerState};

type Answer = Receiver<io::Result<Done>>;

/// The steps under way, and what each machine was last asked.
#[derive(Default)]
pub(super) struct AccountSync {
    /// Each machine's step under way: one at a time.
    running: BTreeMap<MachineId, Running>,
    /// What each machine was last asked, with its copy as it was then.
    asked: BTreeMap<MachineId, Asked>,
}

/// A machine is not asked the same again while its copy has not moved:
/// a step it refused, or one whose effect it has not told yet.
struct Asked {
    want: Want,
    theirs: AccountSet,
    failed: Option<String>,
}

/// What a machine's copy lacks of the merge.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Want {
    /// A held account's record, with its token, taken from `from`.
    Put { record: Record, from: MachineId },
    /// A removal.
    Remove { id: AccountId, changed_ms: i64 },
    /// A provider's active account.
    Activate {
        provider: Provider,
        account: Account,
        set_ms: i64,
    },
}

/// A self-hosted model server in the set (ADR 0056), and how it stands
/// on each machine connected now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedEndpoint {
    pub name: EndpointName,
    pub endpoint: Endpoint,
    pub machines: Vec<(MachineId, EndpointThere)>,
}

/// How an Endpoint stands on one machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointThere {
    /// Its Server holds it, key and all: its models run there.
    Held,
    /// Not yet: the window is carrying it there, or could not
    /// (`account_sync_failure` says why).
    Lacking,
    /// Its Server is from before Endpoints, so it is never given one:
    /// Ferrite there must be updated first.
    Older,
}

struct Running {
    want: Want,
    answer: Answer,
    /// Its token is being taken, before it is put.
    taking: bool,
}

impl Cockpit {
    /// Start adding an account called `name` to the set: `claude
    /// setup-token` on this computer. The answer is `Done::SignInPage`;
    /// `finish_account` takes the code it shows.
    pub fn add_account(&mut self, name: String) -> io::Result<Answer> {
        self.on_this_computer(AccountsStep::Start { name: Some(name) })
    }

    /// Start a new token for the account `id`, which `finish_account`
    /// keeps in its place on every machine.
    pub fn renew_account(&mut self, id: AccountId) -> io::Result<Answer> {
        self.on_this_computer(AccountsStep::Renew { id })
    }

    /// Hand the code an `add_account` or `renew_account` page showed. The
    /// answer is `Done::AccountAdded` or `Done::CodeRefused`.
    pub fn finish_account(&mut self, code: Withheld) -> io::Result<Answer> {
        self.on_this_computer(AccountsStep::Finish { code })
    }

    /// Stop an `add_account` or `renew_account` under way.
    pub fn cancel_account(&mut self) -> io::Result<Answer> {
        self.on_this_computer(AccountsStep::Cancel)
    }

    /// Remove the account `id` from the set: its token is deleted on every
    /// machine, and its Sessions end, as each machine hears of it.
    pub fn remove_account(&mut self, id: AccountId) -> io::Result<Answer> {
        self.on_this_computer(AccountsStep::Remove { id, changed_ms: None })
    }

    /// Make `account` `provider`'s active account on every machine. `Cli`
    /// runs each machine on its own CLI's sign-in.
    pub fn activate_account(&mut self, provider: Provider, account: Account) -> io::Result<Answer> {
        let account = (&account).into();
        self.on_this_computer(AccountsStep::Activate {
            provider,
            account,
            set_ms: None,
        })
    }

    /// The set as the window sees it: the merge of every connected
    /// machine's copy. Each machine's own status for an account is in
    /// `held_accounts`.
    pub fn account_set(&self) -> AccountSet {
        self.copies()
            .values()
            .fold(AccountSet::default(), |merged, copy| merged.merge(copy))
    }

    /// Add a self-hosted model server to the set on this computer, called
    /// `name`, at `address`, with `key` (none: it takes no key) and the
    /// context window its models run with. Its Server asks it what it
    /// serves first, and refuses it in words if it does not answer. The
    /// answer is `Done::Endpoint`.
    pub fn connect_endpoint(
        &mut self,
        name: String,
        address: String,
        key: Option<Withheld>,
        context: Option<u32>,
    ) -> io::Result<Answer> {
        self.on_this_computer(AccountsStep::Connect {
            name,
            address,
            key,
            context,
        })
    }

    /// Ask the Endpoint `id` again what it serves, which every machine
    /// then lists. The answer is `Done::Endpoint`. It is removed as any
    /// account is (`remove_account`).
    pub fn refresh_endpoint(&mut self, id: AccountId) -> io::Result<Answer> {
        self.on_this_computer(AccountsStep::Refresh { id })
    }

    /// Each Endpoint in the set, and how it stands on each machine
    /// connected now.
    pub fn endpoints(&self) -> Vec<SharedEndpoint> {
        let copies = self.copies();
        let merged = copies.values().fold(AccountSet::default(), |merged, copy| merged.merge(copy));
        merged
            .endpoints()
            .map(|(name, endpoint)| {
                let id = name.account_id();
                let machines = copies
                    .iter()
                    .map(|(machine, copy)| {
                        let there = if copy.record(&id) == merged.record(&id) {
                            EndpointThere::Held
                        } else if self.machines.get(machine).is_some_and(|held| held.link.holds_endpoints()) {
                            EndpointThere::Lacking
                        } else {
                            EndpointThere::Older
                        };
                        (*machine, there)
                    })
                    .collect();
                SharedEndpoint {
                    name,
                    endpoint: endpoint.clone(),
                    machines,
                }
            })
            .collect()
    }

    /// `provider`'s active account on `machine`, as its Server last said:
    /// what a Thread there that pins none runs on next. `Cli` until it
    /// says, and on a Server that does not share the set.
    pub fn active_account(&self, machine: MachineId, provider: Provider) -> Account {
        self.shared(machine)
            .account_set()
            .map_or(Account::Cli, |set| set.in_effect().of(provider))
    }

    /// Whether a step is being carried to any machine now.
    pub fn syncing_accounts(&self) -> bool {
        !self.account_sync.running.is_empty()
    }

    /// Why `machine` could not be given what its copy lacks, until its
    /// copy or the set moves.
    pub fn account_sync_failure(&self, machine: MachineId) -> Option<&str> {
        self.account_sync.asked.get(&machine)?.failed.as_deref()
    }

    /// Have each machine read the usage of every account it can run that
    /// has no reading there, which each does once in its Server's life:
    /// Settings › Accounts is open. A Server before it answers
    /// `unsupported`, and nothing waits on any answer.
    pub fn read_missing_usage(&mut self) {
        let machines: Vec<MachineId> = self.machines().collect();
        for machine in machines {
            let _ = self.account_step(machine, AccountsStep::ReadUsage);
        }
    }

    fn on_this_computer(&mut self, step: AccountsStep) -> io::Result<Answer> {
        let here = self
            .this_computer()
            .ok_or_else(|| io::Error::other("This window holds no Server on this computer"))?;
        self.account_step(here, step)
    }

    /// One pump's worth: hear each step's answer, then ask each connected
    /// machine with none under way for the first thing its copy lacks.
    pub(super) fn sync_accounts(&mut self) {
        let running: Vec<MachineId> = self.account_sync.running.keys().copied().collect();
        for machine in running {
            self.hear(machine);
        }
        let copies = self.copies();
        let sync = &mut self.account_sync;
        sync.running.retain(|machine, _| copies.contains_key(machine));
        sync.asked.retain(|machine, _| copies.contains_key(machine));
        let mut merged = copies.values().fold(AccountSet::default(), |merged, copy| merged.merge(copy));
        merged.prune(ferrite_core::clock::now().timestamp_millis());
        for (&machine, theirs) in &copies {
            if self.account_sync.running.contains_key(&machine) {
                continue;
            }
            let Some(want) = self.lacks(machine, theirs, &merged, &copies) else {
                self.account_sync.asked.remove(&machine);
                continue;
            };
            let asked = self.account_sync.asked.get(&machine);
            if asked.is_some_and(|asked| asked.want == want && asked.theirs == *theirs) {
                continue;
            }
            self.ask(machine, want, theirs.clone());
        }
    }

    /// The copy of each connected machine whose Server shares one.
    fn copies(&self) -> BTreeMap<MachineId, AccountSet> {
        let attached: BTreeSet<MachineId> = self
            .machines()
            .filter(|machine| matches!(self.server(*machine), Some(ServerState::Attached { .. })))
            .collect();
        attached
            .into_iter()
            .filter_map(|machine| Some((machine, self.shared(machine).account_set()?.clone())))
            .collect()
    }

    /// The first thing `machine`'s copy `theirs` lacks of `merged`: held
    /// accounts first, so an account is there before it is made active.
    /// An Endpoint is no lack of a Server that does not keep one.
    fn lacks(
        &self,
        machine: MachineId,
        theirs: &AccountSet,
        merged: &AccountSet,
        copies: &BTreeMap<MachineId, AccountSet>,
    ) -> Option<Want> {
        let holds_endpoints = self.machines.get(&machine).is_some_and(|held| held.link.holds_endpoints());
        for record in merged.records() {
            if theirs.record(&record.id) == Some(record) {
                continue;
            }
            if !holds_endpoints && record.held.as_ref().and_then(Held::endpoint).is_some() {
                continue;
            }
            if record.held.is_none() {
                return Some(Want::Remove {
                    id: record.id.clone(),
                    changed_ms: record.changed_ms,
                });
            }
            // A machine whose copy has this very record holds its token:
            // this computer first.
            let here = self.this_computer();
            let mut holders: Vec<MachineId> = copies
                .iter()
                .filter(|(_, copy)| copy.record(&record.id) == Some(record))
                .map(|(machine, _)| *machine)
                .collect();
            holders.sort_by_key(|machine| Some(*machine) != here);
            if let Some(&from) = holders.first() {
                return Some(Want::Put {
                    record: record.clone(),
                    from,
                });
            }
        }
        merged.active().iter().find_map(|(provider, account, set_ms)| {
            (theirs.active().get(provider) != Some((account, set_ms))).then(|| Want::Activate {
                provider,
                account: account.clone(),
                set_ms,
            })
        })
    }

    fn ask(&mut self, machine: MachineId, want: Want, theirs: AccountSet) {
        let started = match &want {
            Want::Put { record, from } => self
                .account_step(*from, AccountsStep::Take { id: record.id.clone() })
                .map(|answer| (answer, true)),
            Want::Remove { id, changed_ms } => {
                let step = AccountsStep::Remove {
                    id: id.clone(),
                    changed_ms: Some(*changed_ms),
                };
                self.account_step(machine, step).map(|answer| (answer, false))
            }
            Want::Activate {
                provider,
                account,
                set_ms,
            } => {
                let step = AccountsStep::Activate {
                    provider: *provider,
                    account: account.into(),
                    set_ms: Some(*set_ms),
                };
                self.account_step(machine, step).map(|answer| (answer, false))
            }
        };
        let failed = match started {
            Ok((answer, taking)) => {
                let running = Running {
                    want: want.clone(),
                    answer,
                    taking,
                };
                self.account_sync.running.insert(machine, running);
                None
            }
            Err(error) => Some(error.to_string()),
        };
        self.account_sync.asked.insert(machine, Asked { want, theirs, failed });
    }

    /// Take the answer to `machine`'s step, if it came: a token taken is
    /// put there next.
    fn hear(&mut self, machine: MachineId) {
        let Some(running) = self.account_sync.running.get(&machine) else {
            return;
        };
        let answer = match running.answer.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("The machine did not answer")),
        };
        let Running { want, taking, .. } = self.account_sync.running.remove(&machine).expect("running");
        let failed = match (&want, taking, answer) {
            (Want::Put { record, from }, true, Ok(Done::AccountToken { token, .. })) => {
                // The token is this record's only while its holder still
                // has the record; else the next pump asks again.
                let current = self.shared(*from).account_set().and_then(|copy| copy.record(&record.id));
                let Some(held) = record.held.clone().filter(|_| current == Some(record)) else {
                    return;
                };
                // Its Server may have been replaced by an older one while
                // the key was taken: an Endpoint put there would be kept as
                // a subscription, its key run as a token.
                let keeps_endpoints = self.machines.get(&machine).is_some_and(|there| there.link.holds_endpoints());
                if held.endpoint().is_some() && !keeps_endpoints {
                    return;
                }
                let put = AccountsStep::Put {
                    id: record.id.clone(),
                    provider: held.provider(),
                    label: held.token().map(|token| token.label.clone()).unwrap_or_default(),
                    made_ms: held.made_ms(),
                    token,
                    changed_ms: Some(record.changed_ms),
                    endpoint: held.endpoint().map(WireEndpoint::from),
                };
                match self.account_step(machine, put) {
                    Ok(answer) => {
                        let running = Running {
                            want,
                            answer,
                            taking: false,
                        };
                        self.account_sync.running.insert(machine, running);
                        return;
                    }
                    Err(error) => error.to_string(),
                }
            }
            (_, false, Ok(Done::Changed { .. })) => return,
            (_, _, Ok(other)) => format!("An answer this window does not expect: {other:?}"),
            (_, _, Err(error)) => error.to_string(),
        };
        if let Some(asked) = self.account_sync.asked.get_mut(&machine) {
            asked.failed = Some(failed);
        }
    }
}

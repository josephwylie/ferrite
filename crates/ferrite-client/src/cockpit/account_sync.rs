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
//! computer's Server, from which the merge carries it; but an Endpoint is
//! added on the first machine that reaches it, its home, and only there
//! asked again or changed (ADR 0057).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use ferrite_core::account::{Account, AccountId, AccountSet, Held, Record};
use ferrite_core::endpoint::{Endpoint, EndpointName, Hosting};
use ferrite_core::protocol::{AccountsStep, Done, WireEndpoint, WireHosting, Withheld};
use ferrite_core::server::ServerId;
use ferrite_core::provider::Provider;

use super::{Cockpit, MachineId, ServerState};

type Answer = Receiver<io::Result<Done>>;

/// What an add no computer reached says after why, when a start command
/// was given: an add finds the server's home by where it answers.
pub(crate) const UNREACHED_WITH_START: &str = "It must be running to be added: Ferrite starts it from then on.";

/// The steps under way, and what each machine was last asked.
#[derive(Default)]
pub(super) struct AccountSync {
    /// Each machine's step under way: one at a time.
    running: BTreeMap<MachineId, Running>,
    /// What each machine was last asked, with its copy as it was then.
    asked: BTreeMap<MachineId, Asked>,
    /// An Endpoint being added.
    connecting: Option<Connecting>,
}

/// An Endpoint being added: each machine that keeps Endpoints is asked in
/// turn, this computer first, until one reaches it and keeps it.
struct Connecting {
    step: AccountsStep,
    left: VecDeque<MachineId>,
    asking: Answer,
    /// Why the first machine asked refused it: what the operator is shown
    /// when none keeps it.
    refused: Option<io::Error>,
    reply: Sender<io::Result<Done>>,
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
    /// Its home, while the window reaches it and has heard how it hosts
    /// it: only then is it asked again or changed.
    pub home: Option<EndpointHome>,
    pub machines: Vec<(MachineId, EndpointThere)>,
}

/// The machine an Endpoint was added on, which alone starts, stops and
/// shares out its server, and how it hosts it, as it last said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointHome {
    pub machine: MachineId,
    pub hosting: Hosting,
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
    /// machine, and its Sessions end, as each machine hears of it. An
    /// Endpoint is removed on its home while it is connected, so its home
    /// lets go of how it hosts it at once.
    pub fn remove_account(&mut self, id: AccountId) -> io::Result<Answer> {
        let step = AccountsStep::Remove { id: id.clone(), changed_ms: None };
        match self.home_of(&id) {
            Some(Some(home)) => self.account_step(home, step),
            _ => self.on_this_computer(step),
        }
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

    /// Add a self-hosted model server to the set, called `name`, at
    /// `address`, with `key` (none: it takes no key), the context window
    /// its models run with, and how its home hosts it. This computer's
    /// Server asks it what it serves first, then each other connected
    /// machine's that keeps Endpoints in turn: the first it answers keeps
    /// it and is its home. Refused, in this computer's words, when none
    /// reaches it, and when the name is held already. The answer is
    /// `Done::Endpoint`; `endpoints` says where its home is.
    pub fn connect_endpoint(
        &mut self,
        name: String,
        address: String,
        key: Option<Withheld>,
        context: Option<u32>,
        hosting: Option<Hosting>,
    ) -> io::Result<Answer> {
        let slug = EndpointName::slug(&name).map_err(io::Error::other)?;
        if self.account_set().held(&slug.account_id()).is_some() {
            return Err(io::Error::other(format!(
                "{slug} is held already: give the server another name, or remove {slug} first."
            )));
        }
        let mut left: VecDeque<MachineId> = self
            .machines()
            .filter(|machine| matches!(self.server(*machine), Some(ServerState::Attached { .. })))
            .filter(|machine| self.machines.get(machine).is_some_and(|held| held.link.holds_endpoints()))
            .collect();
        let here = self.this_computer();
        left.make_contiguous().sort_by_key(|machine| Some(*machine) != here);
        let step = AccountsStep::Connect {
            name,
            address,
            key,
            context,
            hosting: hosting.as_ref().map(WireHosting::from),
        };
        let (reply, answer) = mpsc::channel();
        let first = left
            .pop_front()
            .ok_or_else(|| io::Error::other("No machine this window is connected to keeps self-hosted servers."))?;
        let asking = self.account_step(first, step.clone())?;
        self.account_sync.connecting = Some(Connecting {
            step,
            left,
            asking,
            refused: None,
            reply,
        });
        Ok(answer)
    }

    /// Change the Endpoint `id` on its home: its address, its key (none
    /// keeps the key it has), its context window and how its home hosts
    /// it. Its home asks it again what it serves first, and refuses the
    /// change in words if it does not answer, unless the change gives it
    /// a start command: one its home starts may be off. The answer is
    /// `Done::Endpoint`.
    pub fn edit_endpoint(
        &mut self,
        id: AccountId,
        address: String,
        key: Option<Withheld>,
        context: Option<u32>,
        hosting: Hosting,
    ) -> io::Result<Answer> {
        let home = self.endpoint_home(&id)?;
        let step = AccountsStep::Edit {
            id,
            address,
            key,
            context,
            hosting: WireHosting::from(&hosting),
        };
        self.account_step(home, step)
    }

    /// Ask the Endpoint `id` again, on its home, what it serves, which
    /// every machine then lists. The answer is `Done::Endpoint`. It is
    /// removed as any account is (`remove_account`).
    pub fn refresh_endpoint(&mut self, id: AccountId) -> io::Result<Answer> {
        let home = self.endpoint_home(&id)?;
        self.account_step(home, AccountsStep::Refresh { id })
    }

    /// The machine the Endpoint `id` was added on, or why it cannot be
    /// asked there now.
    fn endpoint_home(&self, id: &AccountId) -> io::Result<MachineId> {
        match self.home_of(id) {
            Some(Some(home)) => Ok(home),
            Some(None) => Err(io::Error::other(format!(
                "{} was added on a computer this window is not connected to: connect it to change {}.",
                id.as_str(),
                id.as_str()
            ))),
            None => Err(io::Error::other(format!("{} is no self-hosted server.", id.as_str()))),
        }
    }

    /// Where the Endpoint `id` lives: `None` when `id` is no Endpoint,
    /// `Some(None)` when its home is not connected.
    fn home_of(&self, id: &AccountId) -> Option<Option<MachineId>> {
        let set = self.account_set();
        let endpoint = set.held(id)?.endpoint()?;
        Some(self.machine_of_server(&endpoint.home))
    }

    /// The connected machine whose Server is `server`.
    fn machine_of_server(&self, server: &ServerId) -> Option<MachineId> {
        self.machines()
            .find(|machine| matches!(self.server(*machine), Some(ServerState::Attached { id: Some(id), .. }) if id == *server))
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
                let home = self.machine_of_server(&endpoint.home).and_then(|machine| {
                    let hosting = self.shared(machine).hosting(&id)?.clone();
                    Some(EndpointHome { machine, hosting })
                });
                SharedEndpoint {
                    home,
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
        self.connect_next();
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

    /// Hear the machine asked to keep the Endpoint being added: kept, it
    /// is the answer; not reached from there, the next machine is asked,
    /// and when none is left, the first such refusal is the answer, which
    /// says, for one given a start command, that it is started only once
    /// added. Any other refusal, from the server or of its name, is the
    /// answer: no other machine is asked to keep what this one was refused.
    fn connect_next(&mut self) {
        let Some(mut connecting) = self.account_sync.connecting.take() else {
            return;
        };
        let refused = match connecting.asking.try_recv() {
            Err(TryRecvError::Empty) => {
                self.account_sync.connecting = Some(connecting);
                return;
            }
            Ok(Ok(kept)) => {
                let _ = connecting.reply.send(Ok(kept));
                return;
            }
            Ok(Err(refused)) if refused.kind() != io::ErrorKind::HostUnreachable => {
                let _ = connecting.reply.send(Err(refused));
                return;
            }
            Ok(Err(refused)) => refused,
            Err(TryRecvError::Disconnected) => io::Error::other("The machine did not answer"),
        };
        connecting.refused.get_or_insert(refused);
        while let Some(next) = connecting.left.pop_front() {
            if let Ok(asking) = self.account_step(next, connecting.step.clone()) {
                connecting.asking = asking;
                self.account_sync.connecting = Some(connecting);
                return;
            }
        }
        let refused = connecting.refused.expect("refused");
        let started = matches!(
            &connecting.step,
            AccountsStep::Connect { hosting: Some(hosting), .. } if hosting.start.is_some()
        );
        let refused = match started {
            true => io::Error::new(refused.kind(), format!("{refused} {UNREACHED_WITH_START}")),
            false => refused,
        };
        let _ = connecting.reply.send(Err(refused));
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

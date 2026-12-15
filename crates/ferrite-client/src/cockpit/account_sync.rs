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
//! added on its home, the machine whose own address it is, else the first
//! that reaches it, and only there asked again or changed (ADR 0057).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use ferrite_core::account::{Account, AccountId, AccountSet, Held, Record};
use ferrite_core::endpoint::{Address, Endpoint, EndpointName, Found, Hosting, Reported, Resting, Whose};
use ferrite_core::protocol::{AccountsStep, Done, WireEndpoint, WireHosting, Withheld};
use ferrite_core::server::ServerId;
use ferrite_core::provider::Provider;

use super::{Cockpit, MachineId, ServerState};

type Answer = Receiver<io::Result<Done>>;

/// What an add no computer reached says after why, when a start command
/// was given: an add asks the server what it serves before it is kept.
pub(crate) const UNREACHED_WITH_START: &str = "It must be running to be added: Ferrite starts it from then on.";

/// How long a machine is given to say whose an address is, or what model
/// servers it found: one silent that long, its link half-open or a name
/// lookup stalled there, claims nothing and found none, and the add or
/// find goes on without it.
pub(crate) const WHOSE_WAIT: Duration = Duration::from_secs(5);

/// The steps under way, and what each machine was last asked.
#[derive(Default)]
pub(super) struct AccountSync {
    /// Each machine's step under way: one at a time.
    running: BTreeMap<MachineId, Running>,
    /// What each machine was last asked, with its copy as it was then.
    asked: BTreeMap<MachineId, Asked>,
    /// An Endpoint being added.
    connecting: Option<Connecting>,
    /// The model servers being found.
    finding: Option<Finding>,
}

/// The model servers being found on each machine that keeps Endpoints
/// (ADR 0058): each machine still asked, what each found so far, each by
/// its place in the answer, and until when the rest are waited for.
struct Finding {
    asked: Vec<(usize, MachineId, Answer)>,
    found: Vec<(usize, MachineId, Vec<Found>)>,
    by: Instant,
    reply: Sender<Vec<(MachineId, Found)>>,
}

/// An Endpoint being added (ADR 0057). Each machine that keeps Endpoints
/// is asked whose its address is, which needs no key; then the one whose
/// own address it is is asked to keep it, and only it, else each in turn,
/// this computer first, until one reaches it.
struct Connecting {
    step: AccountsStep,
    reply: Sender<io::Result<Done>>,
    stage: Stage,
}

enum Stage {
    /// Each machine in the walk's order, and whose it says the address is,
    /// heard until `by`.
    Finding { told: Vec<(MachineId, Told)>, by: Instant },
    Keeping {
        asking: Answer,
        left: VecDeque<MachineId>,
        /// Why the first machine asked did not reach it: what the operator
        /// is shown when none keeps it.
        refused: Option<io::Error>,
    },
}

enum Told {
    Asking(Answer),
    /// A Server before `whose`, or one that did not answer within
    /// `WHOSE_WAIT`, cannot claim the address: `Elsewhere`.
    Whose(Whose),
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

/// The machine an Endpoint was added on, its home, which alone starts,
/// stops and shares out its server, how it hosts it, what the server said
/// of itself, and where it stands toward its rest, as it last said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointHome {
    pub machine: MachineId,
    pub hosting: Hosting,
    pub reported: Reported,
    /// None while the home knows nothing of it; a rest `Due` is on this
    /// computer's clock.
    pub resting: Option<Resting>,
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

    /// Find the model servers listening on each connected machine that
    /// keeps Endpoints (ADR 0058), each machine asked at once. The answer
    /// is every server found, each with the machine it was found on, this
    /// computer's first: once every machine has answered, or `WHOSE_WAIT`
    /// has passed, a machine silent so long, or one from before finding,
    /// having found none. A find replaces one under way, whose answer
    /// never comes.
    pub fn find_endpoints(&mut self) -> io::Result<Receiver<Vec<(MachineId, Found)>>> {
        let keepers = self.keepers()?;
        let asked = keepers
            .into_iter()
            .enumerate()
            .filter_map(|(at, machine)| Some((at, machine, self.account_step(machine, AccountsStep::Find).ok()?)))
            .collect();
        let (reply, answer) = mpsc::channel();
        self.account_sync.finding = Some(Finding {
            asked,
            found: Vec::new(),
            by: ferrite_core::clock::instant() + WHOSE_WAIT,
            reply,
        });
        Ok(answer)
    }

    /// Each connected machine that keeps Endpoints, this computer first;
    /// or why there is none.
    fn keepers(&self) -> io::Result<Vec<MachineId>> {
        let mut keepers: Vec<MachineId> = self
            .machines()
            .filter(|machine| matches!(self.server(*machine), Some(ServerState::Attached { .. })))
            .filter(|machine| self.machines.get(machine).is_some_and(|held| held.link.holds_endpoints()))
            .collect();
        let here = self.this_computer();
        keepers.sort_by_key(|machine| Some(*machine) != here);
        match keepers.is_empty() {
            true => Err(io::Error::other("No machine this window is connected to keeps self-hosted servers.")),
            false => Ok(keepers),
        }
    }

    /// Hear what each machine asked found, and answer once all have, or
    /// their time is up.
    fn find_next(&mut self) {
        let Some(mut finding) = self.account_sync.finding.take() else {
            return;
        };
        let late = ferrite_core::clock::instant() >= finding.by;
        let mut still = Vec::new();
        for (at, machine, answer) in finding.asked {
            let servers = match answer.try_recv() {
                Err(TryRecvError::Empty) if !late => {
                    still.push((at, machine, answer));
                    continue;
                }
                Ok(Ok(Done::ServersFound { servers })) => servers,
                // Silent too long, gone, or from before finding: none.
                Ok(_) | Err(_) => Vec::new(),
            };
            finding.found.push((at, machine, servers));
        }
        if !still.is_empty() {
            finding.asked = still;
            self.account_sync.finding = Some(finding);
            return;
        }
        finding.found.sort_by_key(|(at, _, _)| *at);
        let found = finding.found.into_iter().flat_map(|(_, machine, servers)| servers.into_iter().map(move |server| (machine, server)));
        let _ = finding.reply.send(found.collect());
    }

    /// Add a self-hosted model server to the set, called `name`, at
    /// `address`, with `key` (none: it takes no key), the context window
    /// its models run with, and how its home hosts it. Added `on` a
    /// connected machine that keeps Endpoints, as a server found there
    /// is, that machine alone is asked to keep it, and is its home.
    /// Otherwise its home is the connected machine that keeps Endpoints
    /// whose own address it is, which alone is asked what it serves and
    /// keeps it; when none says so within `WHOSE_WAIT`, and with none
    /// asked for loopback, which is every computer's, this computer's
    /// Server asks it first, then each other's in turn, and the first it
    /// answers keeps it. Refused, in the words of the first asked, when
    /// none reaches it; and before any machine is asked, when the address
    /// is none, the name is held already, or `on` keeps no Endpoints. The
    /// answer is `Done::Endpoint`; `endpoints` says where its home is.
    pub fn connect_endpoint(
        &mut self,
        name: String,
        address: String,
        key: Option<Withheld>,
        context: Option<u32>,
        hosting: Option<Hosting>,
        on: Option<MachineId>,
    ) -> io::Result<Answer> {
        let slug = EndpointName::slug(&name).map_err(io::Error::other)?;
        let everyones = Address::parse(&address).map_err(io::Error::other)?.is_everyones();
        if self.account_set().held(&slug.account_id()).is_some() {
            return Err(io::Error::other(format!(
                "{slug} is held already: give the server another name, or remove {slug} first."
            )));
        }
        let keepers = self.keepers()?;
        if on.is_some_and(|on| !keepers.contains(&on)) {
            return Err(io::Error::other(
                "That computer is not connected to this window, or keeps no self-hosted servers.",
            ));
        }
        let whose = (!everyones).then(|| AccountsStep::Whose { address: address.clone() });
        let step = AccountsStep::Connect {
            name,
            address,
            key,
            context,
            hosting: hosting.as_ref().map(WireHosting::from),
        };
        let (reply, answer) = mpsc::channel();
        if let Some(on) = on {
            self.keep_next(step, reply, VecDeque::from([on]), None);
            return Ok(answer);
        }
        let Some(whose) = whose else {
            self.keep_next(step, reply, keepers.into(), None);
            return Ok(answer);
        };
        let told = keepers
            .into_iter()
            .map(|machine| {
                let told = self
                    .account_step(machine, whose.clone())
                    .map_or(Told::Whose(Whose::Elsewhere), Told::Asking);
                (machine, told)
            })
            .collect();
        let by = ferrite_core::clock::instant() + WHOSE_WAIT;
        self.account_sync.connecting = Some(Connecting {
            step,
            reply,
            stage: Stage::Finding { told, by },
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
                    let shared = self.shared(machine);
                    let hosting = shared.hosting(&id)?.clone();
                    let reported = shared.reported(&id);
                    let resting = shared.resting(&id).map(|resting| match resting {
                        Resting::Due { at_ms } => Resting::Due {
                            at_ms: self.machines.get(&machine).map_or(at_ms, |held| {
                                held.wall(at_ms).duration_since(std::time::UNIX_EPOCH).map_or(0, |at| at.as_millis() as i64)
                            }),
                        },
                        resting => resting,
                    });
                    Some(EndpointHome {
                        machine,
                        hosting,
                        reported,
                        resting,
                    })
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
        self.find_next();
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

    /// Carry the Endpoint being added a step. Once every machine has said
    /// whose its address is, or been silent too long to claim it, the
    /// first whose own it is is asked to keep it, alone; else every
    /// machine is, in turn. Kept, it is the answer;
    /// not reached from there, the next machine is asked, and when none is
    /// left, the first such refusal is the answer, which says, for one
    /// given a start command, that it is started only once added. Any
    /// other refusal, from the server or of its name, is the answer: no
    /// other machine is asked to keep what this one was refused.
    fn connect_next(&mut self) {
        let Some(Connecting { step, reply, stage }) = self.account_sync.connecting.take() else {
            return;
        };
        match stage {
            Stage::Finding { mut told, by } => {
                let late = ferrite_core::clock::instant() >= by;
                for (_, told) in &mut told {
                    let Told::Asking(answer) = told else { continue };
                    *told = match answer.try_recv() {
                        Err(TryRecvError::Empty) if !late => continue,
                        Ok(Ok(Done::Whose { whose })) => Told::Whose(whose),
                        Ok(_) | Err(_) => Told::Whose(Whose::Elsewhere),
                    };
                }
                if told.iter().any(|(_, told)| matches!(told, Told::Asking(_))) {
                    let stage = Stage::Finding { told, by };
                    self.account_sync.connecting = Some(Connecting { step, reply, stage });
                    return;
                }
                let left = match told.iter().find(|(_, told)| matches!(told, Told::Whose(Whose::Here))) {
                    Some((home, _)) => VecDeque::from([*home]),
                    None => told.iter().map(|(machine, _)| *machine).collect(),
                };
                self.keep_next(step, reply, left, None);
            }
            Stage::Keeping { asking, left, refused } => {
                let unreached = match asking.try_recv() {
                    Err(TryRecvError::Empty) => {
                        let stage = Stage::Keeping { asking, left, refused };
                        self.account_sync.connecting = Some(Connecting { step, reply, stage });
                        return;
                    }
                    Ok(Ok(kept)) => {
                        let _ = reply.send(Ok(kept));
                        return;
                    }
                    Ok(Err(refusal)) if refusal.kind() != io::ErrorKind::HostUnreachable => {
                        let _ = reply.send(Err(refusal));
                        return;
                    }
                    Ok(Err(unreached)) => unreached,
                    Err(TryRecvError::Disconnected) => io::Error::other("The machine did not answer"),
                };
                self.keep_next(step, reply, left, Some(refused.unwrap_or(unreached)));
            }
        }
    }

    /// Ask the next machine `left` to keep the Endpoint being added, or,
    /// when none is left, answer with why the first did not reach it, else
    /// why the last could not be asked: its link went since it was counted.
    fn keep_next(&mut self, step: AccountsStep, reply: Sender<io::Result<Done>>, mut left: VecDeque<MachineId>, refused: Option<io::Error>) {
        let mut unasked = None;
        while let Some(next) = left.pop_front() {
            match self.account_step(next, step.clone()) {
                Ok(asking) => {
                    let stage = Stage::Keeping { asking, left, refused };
                    self.account_sync.connecting = Some(Connecting { step, reply, stage });
                    return;
                }
                Err(error) => unasked = Some(error),
            }
        }
        let refused = refused
            .or(unasked)
            .unwrap_or_else(|| io::Error::other("No machine this window is connected to could be asked."));
        let started = matches!(
            &step,
            AccountsStep::Connect { hosting: Some(hosting), .. } if hosting.start.is_some()
        );
        let refused = match started && refused.kind() == io::ErrorKind::HostUnreachable {
            true => io::Error::new(refused.kind(), format!("{refused} {UNREACHED_WITH_START}")),
            false => refused,
        };
        let _ = reply.send(Err(refused));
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

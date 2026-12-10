//! The active account of every machine the window holds, kept as this
//! computer's (ADR 0055). The window is the hub, as for setup sync: one
//! press makes an account active on each machine, first putting it on one
//! that does not hold it, taken from one that does. A machine that
//! connects, or whose active account differs from this computer's, is
//! brought into line the same way, with no step of the operator's. Every
//! step is idempotent, so bringing a machine into line twice changes
//! nothing; a machine that does not answer is left until it connects.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::mpsc::{Receiver, TryRecvError};

use ferrite_core::account::{Account, AccountId};
use ferrite_core::protocol::{AccountsStep, Done};
use ferrite_core::provider::Provider;

use super::{Cockpit, MachineId, ServerState};

/// The machines being brought into line.
#[derive(Default)]
pub(super) struct Activation {
    /// Each machine's under way.
    running: BTreeMap<MachineId, Running>,
    /// What a machine is asked next, once its own under way ends.
    next: BTreeMap<MachineId, Target>,
    /// What each machine could not be brought to, and why: not asked again
    /// until it connects again or what it should have changes.
    failed: BTreeMap<MachineId, (Target, String)>,
}

/// An account active for a provider.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    provider: Provider,
    account: Account,
}

struct Running {
    target: Target,
    step: Step,
    answer: Receiver<io::Result<Done>>,
}

/// Where a machine is on its way to its target.
enum Step {
    /// The account's token, asked of the machine `from`, which holds it.
    Take { from: MachineId },
    /// The account, put on the machine.
    Put,
    /// The account, made active there.
    Activate,
}

impl Cockpit {
    /// Make `account` `provider`'s active account on every machine the
    /// window holds (ADR 0055), first putting it on each that lacks it.
    /// `Cli` sends each back to its own CLI's sign-in. A machine not
    /// connected now is brought into line when it connects.
    pub fn activate_everywhere(&mut self, provider: Provider, account: Account) {
        let target = Target { provider, account };
        for machine in self.attached() {
            self.activation.failed.remove(&machine);
            if self.activation.running.contains_key(&machine) {
                self.activation.next.insert(machine, target.clone());
            } else {
                self.bring(machine, target.clone());
            }
        }
    }

    /// `provider`'s active account on `machine`, as its Server last said:
    /// what a Thread there that pins none runs on next. `Cli` until it
    /// says, and on a Server before accounts.
    pub fn active_account(&self, machine: MachineId, provider: Provider) -> Account {
        self.shared(machine)
            .active_accounts()
            .map_or(Account::Cli, |active| active.of(provider))
    }

    /// Whether any machine is being brought into line now.
    pub fn activating(&self) -> bool {
        !self.activation.running.is_empty() || !self.activation.next.is_empty()
    }

    /// Why `machine` could not be given the active account it should
    /// have, until it connects again or is given another.
    pub fn activation_failure(&self, machine: MachineId) -> Option<&str> {
        self.activation.failed.get(&machine).map(|(_, why)| why.as_str())
    }

    /// One pump's worth: hear each machine's step, start what waited, and
    /// bring each connected machine whose active account differs from
    /// this computer's into line.
    pub(super) fn converge_accounts(&mut self) {
        let running: Vec<MachineId> = self.activation.running.keys().copied().collect();
        for machine in running {
            self.hear_activation(machine);
        }
        let attached = self.attached();
        self.activation.failed.retain(|machine, _| attached.contains(machine));
        self.activation.next.retain(|machine, _| attached.contains(machine));
        for &machine in &attached {
            if !self.activation.running.contains_key(&machine) {
                if let Some(target) = self.activation.next.remove(&machine) {
                    self.bring(machine, target);
                }
            }
        }
        // This computer's is the truth, once it has said it and while
        // nothing moves it.
        let Some(here) = self.this_computer().filter(|here| attached.contains(here)) else {
            return;
        };
        if self.activation.running.contains_key(&here) || self.activation.next.contains_key(&here) {
            return;
        }
        let Some(truth) = self.shared(here).active_accounts().cloned() else {
            return;
        };
        for machine in attached {
            if machine == here || self.activation.running.contains_key(&machine) {
                continue;
            }
            let Some(theirs) = self.shared(machine).active_accounts() else {
                continue;
            };
            let differs = Provider::ALL.into_iter().find(|provider| theirs.of(*provider) != truth.of(*provider));
            let Some(provider) = differs else {
                continue;
            };
            let target = Target {
                provider,
                account: truth.of(provider),
            };
            if self.activation.failed.get(&machine).is_some_and(|(failed, _)| *failed == target) {
                continue;
            }
            self.bring(machine, target);
        }
    }

    /// The machines the window is connected to now.
    fn attached(&self) -> BTreeSet<MachineId> {
        self.machines()
            .filter(|machine| matches!(self.server(*machine), Some(ServerState::Attached { .. })))
            .collect()
    }

    /// Start bringing `machine` to `target`: the account put there first
    /// when it lacks it.
    fn bring(&mut self, machine: MachineId, target: Target) {
        let started = match &target.account {
            Account::Held(id) if !self.holds_account(machine, id) => match self.holder(id) {
                Some(from) => self
                    .account_step(from, AccountsStep::Take { id: id.clone() })
                    .map(|answer| (Step::Take { from }, answer)),
                None => Err(io::Error::other(format!(
                    "No machine this window holds has the account {}",
                    id.as_str()
                ))),
            },
            _ => self.activate(machine, &target).map(|answer| (Step::Activate, answer)),
        };
        self.started(machine, target, started);
    }

    fn started(&mut self, machine: MachineId, target: Target, started: io::Result<(Step, Receiver<io::Result<Done>>)>) {
        match started {
            Ok((step, answer)) => {
                self.activation.running.insert(machine, Running { target, step, answer });
            }
            Err(error) => {
                self.activation.failed.insert(machine, (target, error.to_string()));
            }
        }
    }

    fn activate(&mut self, machine: MachineId, target: &Target) -> io::Result<Receiver<io::Result<Done>>> {
        let step = AccountsStep::Activate {
            provider: target.provider,
            account: (&target.account).into(),
        };
        self.account_step(machine, step)
    }

    /// Take the answer to `machine`'s step, if it came, and ask the next.
    fn hear_activation(&mut self, machine: MachineId) {
        let Some(running) = self.activation.running.get(&machine) else {
            return;
        };
        let answer = match running.answer.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("The machine did not answer")),
        };
        let Running { target, step, .. } = self.activation.running.remove(&machine).expect("running");
        let next = match (step, answer) {
            (Step::Take { from }, Ok(Done::AccountToken { id, token })) => {
                let held = self.shared(from).held_accounts().iter().find(|held| held.id == id).cloned();
                match held {
                    Some(held) => {
                        let put = AccountsStep::Put {
                            id,
                            provider: held.provider,
                            label: held.label,
                            made_ms: held.made_ms,
                            token,
                        };
                        self.account_step(machine, put).map(|answer| (Step::Put, answer))
                    }
                    None => Err(io::Error::other(format!("The account {} left the machine it was taken from", id.as_str()))),
                }
            }
            (Step::Put, Ok(_)) => self.activate(machine, &target).map(|answer| (Step::Activate, answer)),
            (Step::Activate, Ok(_)) => return,
            (_, Ok(other)) => Err(io::Error::other(format!("An answer this window does not expect: {other:?}"))),
            (_, Err(error)) => Err(error),
        };
        self.started(machine, target, next);
    }

    /// Whether `machine` holds the account `id`, as its Server last said.
    fn holds_account(&self, machine: MachineId, id: &AccountId) -> bool {
        self.shared(machine).held_accounts().iter().any(|held| held.id == *id)
    }

    /// A connected machine that holds the account `id`: this computer
    /// when it does.
    fn holder(&self, id: &AccountId) -> Option<MachineId> {
        let attached = self.attached();
        let here = self.this_computer().filter(|here| attached.contains(here));
        here.into_iter()
            .chain(attached.iter().copied())
            .find(|machine| self.holds_account(*machine, id))
    }
}

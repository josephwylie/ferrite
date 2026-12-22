//! The plan-usage card as a popup (ADR 0043), opened from a Composer's
//! ring: the windows of the account it shows and, on a Thread or a draft
//! with a choice of account, its Account section (ADR 0055), whose rows
//! pin it or let it follow. A draft's pin is its Thread's from the first
//! send. Its keys are its own: ↑ ↓ walk the rows and wrap, ⏎ presses the
//! cursor's. A Thread on a self-hosted model draws on no subscription: it
//! has no window and nothing to pin.

use ferrite_core::account::Account;
use ferrite_core::roster::PaneIdentity;
use ferrite_core::LimitWindow;
use ferrite_pane::pane::{AccountChoice, AccountChoices, PlanUsage};
use ferrite_settings::accounts::Runnable;

/// The card up: the Pane whose ring opened it, and the keyboard's row in
/// its Account section.
pub(in crate::cockpit) struct UsageCard {
    pub(in crate::cockpit) pane: PaneIdentity,
    pub(in crate::cockpit) cursor: usize,
}

impl UsageCard {
    /// The cursor `key` moves to among `rows` rows: ↑ ↓ walk them and wrap.
    /// None for any other key.
    pub(super) fn step(&self, key: &str, rows: usize) -> Option<usize> {
        let rows = rows.max(1);
        match key {
            "down" => Some((self.cursor + 1) % rows),
            "up" => Some((self.cursor + rows - 1) % rows),
            _ => None,
        }
    }
}

/// `pin`, while it is one of the accounts in `runnable`.
pub(super) fn runnable_pin<'a>(runnable: &[Runnable], pin: Option<&'a Account>) -> Option<&'a Account> {
    pin.filter(|pin| runnable.iter().any(|each| &each.account == *pin))
}

/// What a Thread on a self-hosted model reads: `Self-hosted` for a plan,
/// no window and no choice of account, so it draws as a held account with
/// no reading does: no ring at all, rather than an empty one.
pub(super) fn self_hosted() -> PlanUsage {
    PlanUsage {
        plan: Some("Self-hosted".into()),
        ..PlanUsage::default()
    }
}

/// What a Thread's ring and card read, with `runnable` the accounts it
/// could run on and `pin` its pin. With a choice of account, the readings
/// and plan of the account the tick is on: its pin, else its provider's
/// active account. With none, `otherwise`.
pub(super) fn thread_usage(
    runnable: Vec<Runnable>,
    pin: Option<&Account>,
    otherwise: impl FnOnce() -> PlanUsage,
) -> PlanUsage {
    let active = runnable
        .iter()
        .find(|each| each.active)
        .map(|each| each.name.clone())
        .unwrap_or_default();
    let choices = runnable
        .iter()
        .map(|each| AccountChoice {
            account: each.account.clone(),
            name: each.name.clone(),
            weekly: each.limits.get(&LimitWindow::weekly()).map(|weekly| weekly.used_fraction),
        })
        .collect();
    let Some(accounts) = AccountChoices::offered(active, choices, pin.cloned()) else {
        return otherwise();
    };
    let shown = runnable.into_iter().find(|each| match pin {
        Some(pin) => &each.account == pin,
        None => each.active,
    });
    match shown {
        Some(shown) => PlanUsage {
            limits: shown.limits,
            plan: shown.plan,
            accounts: Some(accounts),
        },
        None => PlanUsage {
            accounts: Some(accounts),
            ..otherwise()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::account::{AccountId, AccountLabel, AccountSet, Held, Record, Token};
    use ferrite_core::provider::Provider;
    use ferrite_core::MachineId;
    use ferrite_settings::accounts::{runnable, AccountsInputs, MachineFacts, SignIn};

    /// Two held Claude accounts and every CLI signed in, on `machine`.
    fn two_claude_accounts(machine: MachineId) -> AccountsInputs {
        let mut set = AccountSet::default();
        for id in ["a1-work", "b2-studio"] {
            set.apply(Record {
                id: AccountId::new(id),
                changed_ms: 1,
                held: Some(Held::Token(Token {
                    provider: Provider::Claude,
                    label: AccountLabel::default(),
                    made_ms: 1,
                })),
            });
        }
        AccountsInputs {
            set,
            machines: vec![MachineFacts {
                key: machine,
                name: "This computer".into(),
                here: true,
                reachable: true,
                held: Vec::new(),
                accounts: Vec::new(),
                reading: Vec::new(),
                sign_ins: Provider::ALL.map(|provider| (provider, SignIn::SignedIn)).to_vec(),
                failure: None,
            }],
            endpoints: Vec::new(),
        }
    }

    /// A Codex Thread has its CLI sign-in alone to run on, whatever Claude
    /// holds: no choice, so its card reads as it always did. A Claude
    /// Thread there has three.
    #[test]
    fn only_a_provider_with_a_choice_offers_one() {
        let machine = MachineId::mint();
        let inputs = two_claude_accounts(machine);
        let now = ferrite_core::clock::system_time();
        let before = || PlanUsage {
            plan: Some("Plus".into()),
            ..Default::default()
        };
        let codex = thread_usage(runnable(&inputs, Provider::Codex, machine, now), None, before);
        assert!(codex.accounts.is_none(), "one account to run on is no choice");
        assert_eq!(codex.plan.as_deref(), Some("Plus"), "the card as it was");
        let claude = thread_usage(runnable(&inputs, Provider::Claude, machine, now), None, before);
        let choices = claude.accounts.expect("two held and the CLI: a choice");
        assert_eq!(choices.rows(), 4, "Follow active and three accounts");
        assert_eq!(choices.ticked(), 0, "no pin follows");
    }
}

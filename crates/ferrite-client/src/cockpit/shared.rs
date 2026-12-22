//! What every window shares, as a window holds it (ADR 0025): read-only
//! copies of the Server's registry, Notices and providers, and the open
//! Threads, each replaced whole by its latest message. An older Server's
//! Groups are not read.

use ferrite_core::notifications::Notifications;
use ferrite_core::project::Projects;
use std::collections::BTreeMap;

use ferrite_core::account::{Account, AccountId, AccountSet};
use ferrite_core::endpoint::{Hosting, Reported, Resting};
use ferrite_core::protocol::{ProviderState, ServerMessage, Snapshot, WireAccountState, WireHeldAccount};
use ferrite_core::provider::Provider;
use ferrite_core::RateLimits;
use ferrite_core::{ModelInfo, ThreadId};

pub(crate) struct Shared {
    pub(crate) registry: Projects,
    pub(crate) notifications: Notifications,
    providers: Vec<ProviderState>,
    /// The open Threads, in the order they opened.
    pub(crate) open: Vec<ThreadId>,
    /// A provider's models changed since the window last asked.
    models_changed: bool,
    /// An account changed since the window last asked: its label or
    /// readings, whether it is being read, how its token stands, or the set.
    accounts_changed: bool,
    /// Every Factory's Tasks (ADR 0037), and whether they changed since
    /// the window last asked.
    pub(crate) factory: ferrite_core::factory_board::Board,
    factory_changed: bool,
    /// The accounts the machine holds (ADR 0055), each with how its token
    /// stands there, as its Server last said.
    held: Vec<WireHeldAccount>,
    /// Its copy of the set every machine holds, as its Server last said;
    /// `None` until it says, and from a Server that does not share one.
    set: Option<AccountSet>,
    /// How it hosts each Endpoint it is home to, as its Server last said.
    hosting: BTreeMap<AccountId, Hosting>,
    /// What each server it is home to said of itself, as its Server last
    /// said.
    reported: BTreeMap<AccountId, Reported>,
    /// Where each server it rests stands toward its rest, as its Server
    /// last said, on its clock.
    resting: BTreeMap<AccountId, Resting>,
}

impl Shared {
    /// Nothing yet: the shared state before the Engine's first messages.
    pub(crate) fn new() -> Self {
        Self {
            registry: Projects::empty(),
            notifications: Notifications::default(),
            providers: Vec::new(),
            open: Vec::new(),
            models_changed: false,
            accounts_changed: false,
            factory: Default::default(),
            factory_changed: false,
            held: Vec::new(),
            set: None,
            hosting: BTreeMap::new(),
            reported: BTreeMap::new(),
            resting: BTreeMap::new(),
        }
    }

    /// All of it afresh, as a Server's snapshot says it.
    pub(crate) fn attached(&mut self, snapshot: &Snapshot) {
        *self = Self {
            open: snapshot.roster.open.clone(),
            ..Self::new()
        };
        if let Some(registry) = &snapshot.registry {
            self.set_registry(registry);
        }
        if let Some(notices) = &snapshot.notices {
            self.notifications = Notifications::from_wire(notices);
        }
        if let Some(providers) = &snapshot.providers {
            self.providers = providers.clone();
            self.models_changed = true;
        }
        self.factory = snapshot.factory.clone().unwrap_or_default();
        self.factory_changed = true;
    }

    pub(crate) fn receive(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::Roster { roster, .. } => {
                self.open = roster.open.clone();
            }
            ServerMessage::Registry { registry, .. } => self.set_registry(registry),
            ServerMessage::Notices { notices, .. } => {
                self.notifications = Notifications::from_wire(notices);
            }
            ServerMessage::Factory { board, .. } => {
                // Told only the board, the Archive is the one it has.
                let archive = match &board.archive {
                    Some(_) => None,
                    None => self.factory.archive.take(),
                };
                self.factory = board.clone();
                if archive.is_some() {
                    self.factory.archive = archive;
                }
                self.factory_changed = true;
            }
            ServerMessage::Providers { providers, .. } => {
                let models = |providers: &[ProviderState]| -> Vec<Vec<ModelInfo>> {
                    providers.iter().map(|state| state.models.clone()).collect()
                };
                self.models_changed |= models(&self.providers) != models(providers);
                fn accounts(state: &ProviderState) -> (Provider, &Option<RateLimits>, &[WireAccountState]) {
                    (state.provider, &state.limits, &state.accounts)
                }
                self.accounts_changed |= self.providers.iter().map(accounts).ne(providers.iter().map(accounts));
                self.providers = providers.clone();
            }
            ServerMessage::HeldAccounts {
                accounts,
                active,
                removed,
                endpoints,
            } => {
                let set = AccountSet::from_wire(accounts, endpoints, removed.as_deref(), active);
                self.accounts_changed |= self.held != *accounts || self.set != set;
                self.held = accounts.clone();
                self.set = set;
                self.hosting = endpoints
                    .iter()
                    .filter_map(|endpoint| match endpoint.hosting.as_ref()?.to_core() {
                        Ok(hosting) => Some((endpoint.id.clone(), hosting)),
                        Err(error) => {
                            ferrite_core::log!("the hosting of {} could not be read: {error}", endpoint.id.as_str());
                            None
                        }
                    })
                    .collect();
                self.reported = endpoints
                    .iter()
                    .filter_map(|endpoint| Some((endpoint.id.clone(), Reported::from(endpoint.reported?))))
                    .collect();
                self.resting = endpoints
                    .iter()
                    .filter_map(|endpoint| Some((endpoint.id.clone(), endpoint.resting?)))
                    .collect();
            }
            _ => {}
        }
    }

    fn set_registry(&mut self, registry: &serde_json::Value) {
        match Projects::from_wire(registry.clone()) {
            Ok(registry) => self.registry = registry,
            Err(error) => ferrite_core::log!("the server's registry could not be read: {error}"),
        }
    }

    fn provider(&self, provider: Provider) -> Option<&ProviderState> {
        self.providers
            .iter()
            .find(|state| state.provider == provider)
    }

    pub(crate) fn live_sessions(&self, provider: Provider) -> usize {
        self.provider(provider)
            .map_or(0, |state| state.live_sessions)
    }

    pub(crate) fn announced_models(&self, provider: Provider) -> Vec<ModelInfo> {
        self.provider(provider)
            .map(|state| state.models.clone())
            .unwrap_or_default()
    }

    pub(crate) fn account_limits(&self, provider: Provider, account: &Account) -> RateLimits {
        self.provider(provider)
            .and_then(|state| state.limits_of(account))
            .cloned()
            .unwrap_or_default()
    }

    /// Each account the Server reported, with its label and readings, for
    /// every provider.
    pub(crate) fn accounts(&self) -> impl Iterator<Item = (Provider, &WireAccountState)> {
        self.providers
            .iter()
            .flat_map(|state| state.accounts.iter().map(|account| (state.provider, account)))
    }

    pub(crate) fn held_accounts(&self) -> &[WireHeldAccount] {
        &self.held
    }

    /// Its copy of the set every machine holds; `None` until its Server
    /// says, and from one that does not share it.
    pub(crate) fn account_set(&self) -> Option<&AccountSet> {
        self.set.as_ref()
    }

    /// How it hosts the Endpoint `id`, when it is its home.
    pub(crate) fn hosting(&self, id: &AccountId) -> Option<&Hosting> {
        self.hosting.get(id)
    }

    /// What the server of the Endpoint `id` said of itself, when it is its
    /// home: nothing, when it said nothing.
    pub(crate) fn reported(&self, id: &AccountId) -> Reported {
        self.reported.get(id).copied().unwrap_or_default()
    }

    /// Where the server of the Endpoint `id` stands toward its rest, when
    /// it is its home and knows, on its own clock.
    pub(crate) fn resting(&self, id: &AccountId) -> Option<Resting> {
        self.resting.get(id).copied()
    }

    pub(crate) fn take_models_changed(&mut self) -> bool {
        std::mem::take(&mut self.models_changed)
    }

    pub(crate) fn take_accounts_changed(&mut self) -> bool {
        std::mem::take(&mut self.accounts_changed)
    }

    pub(crate) fn take_factory_changed(&mut self) -> bool {
        std::mem::take(&mut self.factory_changed)
    }
}

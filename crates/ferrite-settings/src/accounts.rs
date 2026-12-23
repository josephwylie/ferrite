//! Accounts (ADR 0055): the Settings page that lists every account Ferrite
//! holds and each provider's CLI sign-in, the same on every linked
//! computer, beside the one selected. It owns which account is selected and
//! which one's Remove waits for its confirm. What it lists it reads through
//! a `Source` (`AccountsInputs`: the set as the window merges it, and what
//! each Machine says of it); what the operator asks it says as an
//! `AccountsEvent`, which the window carries out on the whole set.
//!
//! A row is a held account, or a provider's own CLI sign-in. Claude's
//! sign-in reports a name, so computers signed in as one name are one row;
//! the other providers report none, so each has one row for its sign-in.
//! Its usage is the newest reading among the computers it stands for.
//!
//! Under the providers, the servers the operator hosts (ADR 0056), each a
//! row by its name, saying where it answers, what it serves and how it
//! stands on each Machine. No Thread pins one or follows one, so none is
//! an account a Thread could run on (`runnable`).

use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ferrite_client::cockpit::{EndpointThere, SharedEndpoint};
use ferrite_core::account::{Account, AccountId, AccountLabel, AccountSet};
use ferrite_core::endpoint::{Hosting, Power, Resting};
use ferrite_core::protocol::{WireHeldAccount, WireHeldStatus};
use ferrite_core::provider::Provider;
use ferrite_core::{LimitWindow, MachineId, RateLimits};
use ferrite_ui::frame::settings::{self, AccountMenu, ConnectionAction, DetailBody, Fact, RowEnd, Tone};
use ferrite_ui::provider::Origin;
use ferrite_ui::source::Source;
use gpui::{App, Context, EventEmitter, SharedString, Window};

/// What the page draws from, as the window has it this frame.
#[derive(Clone, Debug, Default)]
pub struct AccountsInputs {
    /// The set, as the window merges every Machine's copy.
    pub set: AccountSet,
    /// This computer first, then every other Machine the window holds.
    pub machines: Vec<MachineFacts>,
    /// Each self-hosted server in the set, and how it stands on each
    /// Machine the window reaches.
    pub endpoints: Vec<SharedEndpoint>,
}

/// What one Machine says of the accounts.
#[derive(Clone, Debug)]
pub struct MachineFacts {
    pub key: MachineId,
    pub name: SharedString,
    /// This computer.
    pub here: bool,
    /// The window reaches its Server.
    pub reachable: bool,
    /// The held accounts it holds, with how each token stands there.
    pub held: Vec<WireHeldAccount>,
    /// Each account its Server heard from, with its label and readings.
    pub accounts: Vec<(Provider, Account, AccountLabel, RateLimits)>,
    /// Each account whose usage its Server is reading now.
    pub reading: Vec<(Provider, Account)>,
    /// Whether each provider's CLI is signed in there, once asked.
    pub sign_ins: Vec<(Provider, SignIn)>,
    /// Why it could not be given what its copy lacks.
    pub failure: Option<SharedString>,
}

/// Whether a Machine's CLI is signed in, as far as the window knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignIn {
    /// Asked, not answered yet.
    Checking,
    SignedIn,
    SignedOut,
    /// The CLI holds a sign-in its provider no longer takes.
    Expired,
    /// The CLI cannot tell.
    Unknown,
}

/// What the page asks of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountsEvent {
    /// Add a Claude account, through the sign-in sheet.
    Add,
    /// Add a self-hosted server, through its sheet.
    AddEndpoint,
    /// Change the self-hosted server `id` on its home, through its sheet.
    EditEndpoint(AccountId),
    /// Host the self-hosted server `id` as this on its home, all else as
    /// it is kept: its "Free the GPU when idle" flipped. The window says
    /// how that went (`hosted`).
    SetHosting(AccountId, Hosting),
    /// Ask the self-hosted server `id` again what it serves; the window
    /// says how that went (`refreshed`).
    Refresh(AccountId),
    /// Make `account` the provider's active account everywhere.
    Activate(Provider, Account),
    /// A new token for the account, named as its row is, through the
    /// sign-in sheet.
    Renew(AccountId, SharedString),
    /// Remove the account or the server from the set, on every Machine.
    Remove(AccountId),
    /// Sign the provider's CLI in on the Machine (ADR 0051).
    SignIn(MachineId, Provider),
    /// The page was opened: each Machine reads the usage of every account
    /// it can run.
    Shown,
}

/// Which row is which, from one frame to the next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Held(AccountId),
    /// A provider's CLI sign-in; Claude's by the name it reports.
    Cli(Provider, Option<String>),
    /// A self-hosted server.
    Endpoint(AccountId),
}

impl Key {
    /// The record it is in the set: a held account's or a server's.
    fn id(&self) -> Option<&AccountId> {
        match self {
            Key::Held(id) | Key::Endpoint(id) => Some(id),
            Key::Cli(..) => None,
        }
    }
}

/// One row, as the page lists it.
struct Listed {
    key: Key,
    provider: Provider,
    name: SharedString,
    plan: Option<SharedString>,
    active: bool,
    limits: RateLimits,
    /// A Machine it counts is reading its usage now.
    reading: bool,
    /// It is a CLI sign-in that expired on a Machine, and none that works
    /// has read it.
    expired: bool,
    machines: Vec<Standing>,
}

/// Where the account stands on one Machine.
struct Standing {
    name: SharedString,
    tone: Tone,
    status: SharedString,
    /// Why, under the pointer.
    why: Option<SharedString>,
    sign_in: Option<(MachineId, Provider)>,
}

/// A self-hosted server, as the page lists it.
struct Served {
    id: AccountId,
    name: SharedString,
    endpoint: ferrite_core::endpoint::Endpoint,
    /// Its home while the window reaches it (`SharedEndpoint::home`): only
    /// there is it asked again or changed.
    home: Option<Home>,
    machines: Vec<Standing>,
}

/// The Machine a server was added on, by name, how it hosts it, what the
/// server said of itself there, and where it stands toward its rest.
struct Home {
    name: SharedString,
    hosting: Hosting,
    reported: ferrite_core::endpoint::Reported,
    resting: Option<Resting>,
}

/// A server's Refresh models, from its ask until the next.
enum Refresh {
    Asking,
    Refused(SharedString),
}

/// What the CLI sign-in row is called, with no name to give it.
const CLI_SIGN_IN: &str = "CLI sign-in";
/// Where a server lives while the window does not reach that computer.
const NOT_CONNECTED: &str = "Not connected";
/// The usage line with no reading.
const NOT_REPORTED: &str = "Not reported";
/// The usage line with no reading, while one is being read.
const READING: &str = "Reading\u{2026}";
/// The switch that has a server's home free its GPU once it idles.
const FREES: &str = "Free the GPU when idle";
/// How long after the minute a rest's count is due to drop it is drawn
/// again: the timer and the wall clock never quite agree.
const RECOUNT_AFTER: Duration = Duration::from_millis(250);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

pub struct AccountsView {
    inputs: Source<AccountsInputs, ()>,
    selected: Option<Key>,
    /// The row to select once the set lists it: a server just added, or an
    /// account the window opens the page on.
    wanted: Option<Key>,
    /// The account or server whose Remove waits for its confirm.
    asking: Option<AccountId>,
    /// The server last asked again what it serves, and how that went.
    refresh: Option<(AccountId, Refresh)>,
    /// A server whose "Free the GPU when idle" was flipped, to this, until
    /// its home says so or refuses.
    switching: Option<(AccountId, bool)>,
    /// When the rest shown next counts down, and the timer that draws the
    /// page again then.
    recount: Option<(SystemTime, gpui::Task<()>)>,
}

impl EventEmitter<AccountsEvent> for AccountsView {}

fn action(
    cx: &Context<AccountsView>,
    act: impl Fn(&mut AccountsView, &mut Context<AccountsView>) + 'static,
) -> settings::WindowAct {
    let view = cx.entity().downgrade();
    Rc::new(move |_: &mut Window, cx: &mut App| {
        let _ = view.update(cx, |view, cx| act(view, cx));
    })
}

impl AccountsView {
    pub fn new(inputs: Source<AccountsInputs, ()>) -> Self {
        Self {
            inputs,
            selected: None,
            wanted: None,
            asking: None,
            refresh: None,
            switching: None,
            recount: None,
        }
    }

    /// Select the server `id` as soon as the set lists it: one the window
    /// just added.
    pub fn select_endpoint(&mut self, id: AccountId, cx: &mut Context<Self>) {
        self.select(Key::Endpoint(id), cx);
    }

    pub fn select(&mut self, key: Key, cx: &mut Context<Self>) {
        self.wanted = Some(key);
        cx.notify();
    }

    /// How the Refresh of `id` went: done, or refused in these words.
    pub fn refreshed(&mut self, id: AccountId, refused: Option<SharedString>, cx: &mut Context<Self>) {
        if self.refresh.as_ref().is_some_and(|(asked, _)| *asked == id) {
            self.refresh = refused.map(|said| (id, Refresh::Refused(said)));
            cx.notify();
        }
    }

    /// How the change of `id`'s hosting from its "Free the GPU when idle"
    /// went: done, or refused in these words.
    pub fn hosted(&mut self, id: AccountId, refused: Option<SharedString>, cx: &mut Context<Self>) {
        if self.switching.as_ref().is_some_and(|(asked, _)| *asked == id) {
            self.switching = None;
            if let Some(said) = refused {
                self.refresh = Some((id, Refresh::Refused(said)));
            }
            cx.notify();
        }
    }

    /// Draw the page again when the rest shown next counts down, at `next`.
    fn recount_at(&mut self, next: Option<SystemTime>, now: SystemTime, cx: &mut Context<Self>) {
        if self.recount.as_ref().map(|(at, _)| *at) == next {
            return;
        }
        self.recount = next.map(|at| {
            let wait = at.duration_since(now).unwrap_or_default() + RECOUNT_AFTER;
            let drawn = cx.spawn(async move |view, cx| {
                cx.background_executor().timer(wait).await;
                let _ = view.update(cx, |view, cx| {
                    view.recount = None;
                    cx.notify();
                });
            });
            (at, drawn)
        });
    }

    fn refreshing(&self, id: &AccountId) -> bool {
        matches!(&self.refresh, Some((asked, Refresh::Asking)) if asked == id)
    }

    /// Read from `inputs` from now: a visual reference's fixture.
    pub fn read_from(&mut self, inputs: Source<AccountsInputs, ()>, cx: &mut Context<Self>) {
        self.inputs = inputs;
        cx.notify();
    }

    /// The page, for the Settings sheet.
    pub fn page(&mut self, cx: &mut Context<Self>) -> settings::AccountsPage {
        let inputs = self.inputs.read(&(), cx).unwrap_or_default();
        let now = ferrite_core::clock::system_time();
        let listed = listed(&inputs, now);
        let servers = servers(&inputs);
        let keys: Vec<Key> = listed
            .iter()
            .map(|row| row.key.clone())
            .chain(servers.iter().map(|server| Key::Endpoint(server.id.clone())))
            .collect();
        if let Some(wanted) = self.wanted.take_if(|wanted| keys.contains(wanted)) {
            self.selected = Some(wanted);
        }
        if !self.selected.as_ref().is_some_and(|selected| keys.contains(selected)) {
            self.selected = keys.first().cloned();
        }
        let held = |id: &AccountId| keys.iter().any(|key| key.id() == Some(id));
        if !self.asking.as_ref().is_some_and(held) {
            self.asking = None;
        }
        if !self.refresh.as_ref().is_some_and(|(id, _)| held(id)) {
            self.refresh = None;
        }
        let switched = |(id, on): &(AccountId, bool)| {
            servers.iter().any(|server| {
                &server.id == id && server.home.as_ref().is_some_and(|home| home.hosting.unloads_after().is_some() != *on)
            })
        };
        if !self.switching.as_ref().is_some_and(switched) {
            self.switching = None;
        }
        let here = inputs
            .machines
            .iter()
            .find(|machine| machine.here)
            .or_else(|| inputs.machines.iter().find(|machine| machine.reachable))
            .map(|machine| machine.key);
        let mut groups: Vec<settings::AccountGroup> = Provider::ALL
            .into_iter()
            .map(|provider| settings::AccountGroup {
                origin: Origin::Provider(provider),
                add: action(cx, move |_, cx| match (provider, here) {
                    (Provider::Claude, _) => cx.emit(AccountsEvent::Add),
                    (_, Some(here)) => cx.emit(AccountsEvent::SignIn(here, provider)),
                    (_, None) => {}
                }),
                rows: listed
                    .iter()
                    .filter(|row| row.provider == provider)
                    .map(|row| {
                        let end = RowEnd::Account {
                            active: row.active,
                            tight: row
                                .limits
                                .get(&LimitWindow::weekly())
                                .filter(|weekly| tight(weekly.used_fraction))
                                .map(|weekly| percent(weekly.used_fraction)),
                        };
                        self.row(row.key.clone(), row.name.clone(), end, cx)
                    })
                    .collect(),
            })
            .collect();
        groups.push(settings::AccountGroup {
            origin: Origin::SelfHosted,
            add: action(cx, |_, cx| cx.emit(AccountsEvent::AddEndpoint)),
            rows: servers
                .iter()
                .map(|server| {
                    let end = RowEnd::Models {
                        count: server.endpoint.models.len().to_string().into(),
                        refreshing: self.refreshing(&server.id),
                    };
                    self.row(Key::Endpoint(server.id.clone()), server.name.clone(), end, cx)
                })
                .collect(),
        });
        let mut recount = None;
        let detail = match &self.selected {
            Some(Key::Endpoint(id)) => servers.into_iter().find(|server| &server.id == id).map(|server| {
                let (detail, next) = self.server_detail(server, now, cx);
                recount = next;
                detail
            }),
            selected => listed
                .into_iter()
                .find(|row| Some(&row.key) == selected.as_ref())
                .map(|row| self.detail(row, now, cx)),
        };
        self.recount_at(recount, now, cx);
        settings::AccountsPage { groups, detail }
    }

    /// A row of the list, which selects it.
    fn row(&self, key: Key, name: SharedString, end: RowEnd, cx: &Context<Self>) -> settings::AccountRow {
        settings::AccountRow {
            name,
            end,
            selected: Some(&key) == self.selected.as_ref(),
            select: action(cx, move |view, cx| {
                view.selected = Some(key.clone());
                view.asking = None;
                cx.notify();
            }),
        }
    }

    /// The `⋯` of the account or server `id`: `actions`, then Remove, which
    /// asks for its confirm first.
    fn menu(&self, id: AccountId, mut actions: Vec<ConnectionAction>, cx: &Context<Self>) -> AccountMenu {
        if self.asking.as_ref() == Some(&id) {
            return AccountMenu::Confirm {
                cancel: action(cx, |view, cx| {
                    view.asking = None;
                    cx.notify();
                }),
                confirm: action(cx, move |view, cx| {
                    view.asking = None;
                    cx.emit(AccountsEvent::Remove(id.clone()));
                    cx.notify();
                }),
            };
        }
        actions.push(ConnectionAction {
            id: "account-remove".into(),
            label: "Remove".into(),
            enabled: true,
            act: action(cx, move |view, cx| {
                view.asking = Some(id.clone());
                cx.notify();
            }),
        });
        AccountMenu::Actions(actions)
    }

    /// The server selected: its facts, its "Free the GPU when idle" and
    /// when it is rested, what it serves, how it stands on each Machine,
    /// and its Edit and Refresh models, which its home answers, and
    /// Remove. Beside it, when the rest it says counts down next.
    fn server_detail(&self, server: Served, now: SystemTime, cx: &Context<Self>) -> (settings::AccountDetail, Option<SystemTime>) {
        let facts = facts(&server);
        let frees = server.home.as_ref().and_then(|home| self.frees(&server.id, &home.hosting, home.reported.unloads, cx));
        let rest = server.home.as_ref().and_then(|home| rest(&home.hosting, home.resting, now));
        let (rest, next) = rest.unzip();
        let Served {
            id,
            name,
            endpoint,
            home,
            machines,
            ..
        } = server;
        let refreshing = self.refreshing(&id);
        let refresh = ConnectionAction {
            id: "endpoint-refresh".into(),
            label: "Refresh models".into(),
            enabled: !refreshing,
            act: action(cx, {
                let id = id.clone();
                move |view, cx| {
                    view.refresh = Some((id.clone(), Refresh::Asking));
                    cx.emit(AccountsEvent::Refresh(id.clone()));
                    cx.notify();
                }
            }),
        };
        let refused = match &self.refresh {
            Some((asked, Refresh::Refused(said))) if *asked == id => Some(said.clone()),
            _ => None,
        };
        let edit = ConnectionAction {
            id: "endpoint-edit".into(),
            label: "Edit".into(),
            enabled: true,
            act: action(cx, {
                let id = id.clone();
                move |_, cx| cx.emit(AccountsEvent::EditEndpoint(id.clone()))
            }),
        };
        let actions = match home {
            Some(_) => vec![edit, refresh],
            None => Vec::new(),
        };
        let detail = settings::AccountDetail {
            origin: Origin::SelfHosted,
            name,
            menu: self.menu(id, actions, cx),
            body: DetailBody::Endpoint {
                facts,
                frees,
                rest,
                models: endpoint.models.into_iter().map(SharedString::from).collect(),
                refreshing,
                refused,
            },
            machines: machines.into_iter().map(|standing| machine(standing, cx)).collect(),
        };
        (detail, next.flatten())
    }

    /// The "Free the GPU when idle" switch of the server `id`, hosted as
    /// `hosting`, where its home can unload it (`unloads`) or already
    /// does: flipped, it asks its home to unload it after its minutes, or
    /// to rest it no more, as at once as the window asks.
    fn frees(&self, id: &AccountId, hosting: &Hosting, unloads: bool, cx: &Context<Self>) -> Option<settings::Frees> {
        let minutes = hosting.unloads_after();
        if !unloads && minutes.is_none() {
            return None;
        }
        let switching = self.switching.as_ref().filter(|(asked, _)| asked == id);
        let on = switching.map_or(minutes.is_some(), |(_, on)| *on);
        let flipped = match on {
            true => Hosting { slots: hosting.slots, power: None },
            false => Hosting {
                slots: hosting.slots,
                power: Some(Power::Unload { idle_minutes: crate::endpoint::IDLE_MINUTES }),
            },
        };
        let id = id.clone();
        Some(settings::Frees {
            on,
            after: format!("after {} min", minutes.unwrap_or(crate::endpoint::IDLE_MINUTES)).into(),
            toggle: ConnectionAction {
                id: "endpoint-frees".into(),
                label: FREES.into(),
                enabled: switching.is_none(),
                act: action(cx, move |view, cx| {
                    view.switching = Some((id.clone(), !on));
                    cx.emit(AccountsEvent::SetHosting(id.clone(), flipped.clone()));
                    cx.notify();
                }),
            },
        })
    }

    fn detail(&self, row: Listed, now: SystemTime, cx: &Context<Self>) -> settings::AccountDetail {
        let Listed {
            key,
            provider,
            name,
            plan,
            active,
            limits,
            reading,
            expired,
            machines,
        } = row;
        let account = match &key {
            Key::Held(id) | Key::Endpoint(id) => Account::Held(id.clone()),
            Key::Cli(..) => Account::Cli,
        };
        let make_active = (!active).then(|| {
            action(cx, move |_, cx| cx.emit(AccountsEvent::Activate(provider, account.clone())))
        });
        let menu = match key {
            Key::Held(id) => {
                let renew = (id.clone(), name.clone());
                let renew = ConnectionAction {
                    id: "account-renew".into(),
                    label: "Renew".into(),
                    enabled: true,
                    act: action(cx, move |_, cx| {
                        let (id, name) = renew.clone();
                        cx.emit(AccountsEvent::Renew(id, name))
                    }),
                };
                self.menu(id, vec![renew], cx)
            }
            Key::Cli(..) | Key::Endpoint(_) => AccountMenu::None,
        };
        let read = read_ago(&limits, now);
        let windows: Vec<_> = limits
            .iter()
            .map(|limit| settings::UsageWindow {
                name: limit.window.name().into(),
                used: limit.used_fraction.clamp(0., 1.),
                pace: limit.pace(now),
                percent: percent(limit.used_fraction),
                tight: tight(limit.used_fraction),
                resets: ferrite_pane::pane::reset_label(limit, now),
            })
            .collect();
        let read = match read {
            Some(read) => Some(read),
            // Its Machine's line says why there is none.
            None if windows.is_empty() && expired => None,
            None if windows.is_empty() && reading => Some(READING.into()),
            None if windows.is_empty() => Some(NOT_REPORTED.into()),
            None => Some(SharedString::default()),
        };
        settings::AccountDetail {
            origin: Origin::Provider(provider),
            name,
            menu,
            body: DetailBody::Account {
                plan,
                make_active,
                read,
                windows,
            },
            machines: machines.into_iter().map(|standing| machine(standing, cx)).collect(),
        }
    }
}

/// A Machine's line, its Sign in asking the window.
fn machine(standing: Standing, cx: &Context<AccountsView>) -> settings::AccountMachine {
    settings::AccountMachine {
        name: standing.name,
        tone: standing.tone,
        status: standing.status,
        why: standing.why,
        sign_in: standing
            .sign_in
            .map(|(machine, provider)| action(cx, move |_, cx| cx.emit(AccountsEvent::SignIn(machine, provider)))),
    }
}

/// A server's facts, top to bottom, each only with a value: where it
/// answers, the computer it was added on, its context window, and how
/// that computer hosts it. The context window and slots are the
/// operator's, else what the server said of itself.
fn facts(server: &Served) -> Vec<Fact> {
    let hosting = server.home.as_ref().map(|home| &home.hosting);
    let reported = server.home.as_ref().map(|home| home.reported).unwrap_or_default();
    let fact = |title, value: Option<SharedString>, command| value.map(|value| Fact { title, value, command });
    let computer = server.home.as_ref().map_or_else(|| NOT_CONNECTED.into(), |home| home.name.clone());
    let slots = hosting.and_then(|hosting| hosting.slots).or(reported.slots);
    [
        fact("Address", Some(server.endpoint.address.to_string().into()), false),
        fact("Computer", Some(computer), false),
        fact("Context window", server.endpoint.context.or(reported.context).map(tokens), false),
        fact("Slots", slots.map(|slots| slots.to_string().into()), false),
        fact("Starts with", hosting.and_then(Hosting::start).map(|start| start.to_string().into()), true),
        fact(
            "Stops after",
            hosting.and_then(Hosting::stop).map(|stop| format!("{} min idle", stop.idle_minutes).into()),
            false,
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// When a server hosted as `hosting`, standing as its home says
/// (`resting`), is rested, as the detail says it at `now`, and when that
/// next counts down: none while nothing rests it or nothing is known.
fn rest(hosting: &Hosting, resting: Option<Resting>, now: SystemTime) -> Option<(SharedString, Option<SystemTime>)> {
    let unloads = hosting.unloads_after().is_some();
    if !unloads && hosting.stop().is_none() {
        return None;
    }
    let said = |freed: &str, stopped: &str| SharedString::from(if unloads { freed } else { stopped }.to_owned());
    match resting? {
        Resting::InUse => Some(("In use".into(), None)),
        Resting::Rested => Some((said("GPU freed", "Stopped"), None)),
        Resting::Unknown => None,
        Resting::Due { at_ms } => {
            let at = UNIX_EPOCH + Duration::from_millis(u64::try_from(at_ms).unwrap_or_default());
            let left = at.duration_since(now).unwrap_or_default().as_millis();
            if left == 0 {
                return Some((said("Freeing the GPU\u{2026}", "Stopping\u{2026}"), None));
            }
            let minutes = left.div_ceil(60_000) as u64;
            let words = match unloads {
                true => format!("Frees the GPU in {minutes} min"),
                false => format!("Stops in {minutes} min"),
            };
            Some((words.into(), Some(at - Duration::from_secs((minutes - 1) * 60))))
        }
    }
}

/// A context window as the detail says it: `131,072 tokens`.
pub(crate) fn tokens(count: u32) -> SharedString {
    let digits = count.to_string();
    let mut grouped = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{grouped} tokens").into()
}

/// A share as the usage surfaces print it: `93%`.
pub(crate) fn percent(fraction: f32) -> SharedString {
    format!("{}%", (fraction.clamp(0., 1.) * 100.).round() as u32).into()
}

/// A window that runs tight: the warning's colour.
pub(crate) fn tight(fraction: f32) -> bool {
    fraction >= ferrite_ui::theme::USAGE_TIGHT
}

/// How long ago the newest of `limits` was read, where any says.
pub(crate) fn read_ago(limits: &RateLimits, now: SystemTime) -> Option<SharedString> {
    let at = limits.iter().filter_map(|limit| limit.saved_at).max()?;
    let ago = ferrite_ui::age::since_label(UNIX_EPOCH + Duration::from_secs(at), now);
    Some(match ago.is_empty() {
        true => "Read just now".into(),
        false => format!("Read {ago} ago").into(),
    })
}

/// Every row, by provider in `Provider::ALL` order: held subscriptions by
/// when they were made, then the CLI sign-in's. An Endpoint is no row
/// here: no Thread pins or follows one.
fn listed(inputs: &AccountsInputs, now: SystemTime) -> Vec<Listed> {
    let in_effect = inputs.set.in_effect();
    let now_ms = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
    let mut rows = Vec::new();
    for provider in Provider::ALL {
        let active = in_effect.of(provider);
        let mut held: Vec<_> = inputs
            .set
            .records()
            .filter_map(|record| Some((&record.id, record.held.as_ref()?.token()?)))
            .filter(|(_, held)| held.provider == provider)
            .collect();
        held.sort_by_key(|(id, held)| (held.made_ms, (*id).clone()));
        for (id, record) in held {
            let account = Account::Held(id.clone());
            // The name the operator gave wins; a plan comes as reported.
            let reported = reported_label(inputs, provider, &account);
            let label = AccountLabel {
                name: record.label.name.clone().or(reported.name),
                plan: reported.plan.or_else(|| record.label.plan.clone()),
            };
            let limits = readings(inputs, provider, &account, |_| true);
            let reading = being_read(inputs, provider, &account, |_| true);
            rows.push(Listed {
                key: Key::Held(id.clone()),
                provider,
                name: label
                    .name
                    .clone()
                    .map(SharedString::from)
                    .unwrap_or_else(|| stand_in(id)),
                plan: label.plan.map(SharedString::from),
                active: active == account,
                limits,
                reading,
                expired: false,
                machines: inputs
                    .machines
                    .iter()
                    .map(|machine| held_standing(machine, id, now_ms))
                    .collect(),
            });
        }
        // Claude's sign-in by the names it reports; another's as one.
        let mut names: Vec<String> = match provider {
            Provider::Claude => inputs
                .machines
                .iter()
                .filter_map(|machine| cli_label(machine, provider)?.name)
                .collect(),
            _ => Vec::new(),
        };
        names.sort();
        names.dedup();
        let names: Vec<Option<String>> = if names.is_empty() {
            vec![None]
        } else {
            names.into_iter().map(Some).collect()
        };
        for name in names {
            let signed_in_as = |machine: &MachineFacts| {
                name.is_none() || cli_label(machine, provider).and_then(|label| label.name) == name
            };
            let limits = readings(inputs, provider, &Account::Cli, signed_in_as);
            let reading = being_read(inputs, provider, &Account::Cli, signed_in_as);
            // A reading by a sign-in that works stands for the account.
            let is = |machine: &MachineFacts, sign_in| {
                signed_in_as(machine) && machine.sign_ins.contains(&(provider, sign_in))
            };
            let expired = inputs.machines.iter().any(|machine| is(machine, SignIn::Expired))
                && readings(inputs, provider, &Account::Cli, |machine| is(machine, SignIn::SignedIn)).is_empty();
            let plan = inputs
                .machines
                .iter()
                .filter(|machine| signed_in_as(machine))
                .find_map(|machine| cli_label(machine, provider)?.plan);
            rows.push(Listed {
                key: Key::Cli(provider, name.clone()),
                provider,
                name: name.clone().map_or(CLI_SIGN_IN.into(), SharedString::from),
                plan: plan.map(SharedString::from),
                active: active == Account::Cli,
                limits,
                reading,
                expired,
                machines: inputs
                    .machines
                    .iter()
                    .map(|machine| cli_standing(machine, provider, name.as_deref()))
                    .collect(),
            });
        }
    }
    rows
}

/// Every self-hosted server, oldest first, and how it stands on each
/// Machine as the page lists them.
fn servers(inputs: &AccountsInputs) -> Vec<Served> {
    let mut servers: Vec<Served> = inputs
        .endpoints
        .iter()
        .map(|shared| Served {
            id: shared.name.account_id(),
            name: shared.name.to_string().into(),
            endpoint: shared.endpoint.clone(),
            home: shared.home.as_ref().and_then(|home| {
                let machine = inputs.machines.iter().find(|machine| machine.key == home.machine)?;
                Some(Home {
                    name: machine.name.clone(),
                    hosting: home.hosting.clone(),
                    reported: home.reported,
                    resting: home.resting,
                })
            }),
            machines: inputs
                .machines
                .iter()
                .map(|machine| {
                    let there = shared
                        .machines
                        .iter()
                        .find(|(each, _)| *each == machine.key)
                        .map(|(_, there)| *there);
                    served_standing(machine, there)
                })
                .collect(),
        })
        .collect();
    servers.sort_by(|a, b| (a.endpoint.made_ms, &a.name).cmp(&(b.endpoint.made_ms, &b.name)));
    servers
}

/// An account a Thread could run on, named and read as the page lists it.
pub struct Runnable {
    pub account: Account,
    pub name: SharedString,
    pub plan: Option<SharedString>,
    /// Its provider's active account.
    pub active: bool,
    pub limits: RateLimits,
}

/// An account's usage, as the Usage page lists it.
pub(crate) struct AccountUsage {
    pub key: Key,
    pub provider: Provider,
    pub name: SharedString,
    pub plan: Option<SharedString>,
    pub limits: RateLimits,
    /// A Machine is reading it now.
    pub reading: bool,
    /// It is a CLI sign-in that expired on a Machine, and none that works
    /// has read it.
    pub expired: bool,
}

/// Every account's usage, in the page's order, but not a CLI sign-in that
/// every Machine says is signed out and none has read.
pub(crate) fn usages(inputs: &AccountsInputs, now: SystemTime) -> Vec<AccountUsage> {
    let signed_out =
        |provider| inputs.machines.iter().all(|machine| machine.sign_ins.contains(&(provider, SignIn::SignedOut)));
    listed(inputs, now)
        .into_iter()
        .filter(|row| {
            !matches!(row.key, Key::Cli(..)) || !row.limits.is_empty() || !signed_out(row.provider)
        })
        .map(|row| AccountUsage {
            key: row.key,
            expired: row.expired,
            provider: row.provider,
            name: row.name,
            plan: row.plan,
            limits: row.limits,
            reading: row.reading,
        })
        .collect()
}

/// The accounts a Thread of `provider` on `machine` could run on, as the
/// page lists them: the provider's held accounts, then `machine`'s own CLI
/// sign-in, unless it is signed out there.
pub fn runnable(inputs: &AccountsInputs, provider: Provider, machine: MachineId, now: SystemTime) -> Vec<Runnable> {
    let there = inputs.machines.iter().find(|each| each.key == machine);
    let signed_out = there.is_some_and(|there| there.sign_ins.contains(&(provider, SignIn::SignedOut)));
    let signed_in_as = there.and_then(|there| cli_label(there, provider)?.name);
    listed(inputs, now)
        .into_iter()
        .filter(|row| row.provider == provider)
        .filter_map(|row| {
            let account = match row.key {
                Key::Held(id) => Account::Held(id),
                Key::Cli(_, name) if name == signed_in_as && !signed_out => Account::Cli,
                Key::Cli(..) | Key::Endpoint(_) => return None,
            };
            Some(Runnable {
                account,
                name: row.name,
                plan: row.plan,
                active: row.active,
                limits: row.limits,
            })
        })
        .collect()
}

/// A held account with no name yet: `Account 3f9a`, from the random part
/// of its id (`claude-3f9a…`).
fn stand_in(id: &AccountId) -> SharedString {
    let random = id.as_str().rsplit('-').next().unwrap_or_default();
    let short: String = random.chars().filter(char::is_ascii_alphanumeric).take(4).collect();
    format!("Account {short}").into()
}

/// What the Machines' Servers last heard `account` report of itself: the
/// first name and the first plan any of them heard.
fn reported_label(inputs: &AccountsInputs, provider: Provider, account: &Account) -> AccountLabel {
    let labels = || {
        inputs
            .machines
            .iter()
            .flat_map(|machine| &machine.accounts)
            .filter(|(each, kind, ..)| *each == provider && kind == account)
            .map(|(_, _, label, _)| label)
    };
    AccountLabel {
        name: labels().find_map(|label| label.name.clone()),
        plan: labels().find_map(|label| label.plan.clone()),
    }
}

/// What a Machine's own CLI sign-in reported itself as.
fn cli_label(machine: &MachineFacts, provider: Provider) -> Option<AccountLabel> {
    machine
        .accounts
        .iter()
        .find(|(each, account, ..)| *each == provider && *account == Account::Cli)
        .map(|(_, _, label, _)| label.clone())
}

/// The newest reading of each window of `account`, among the Machines
/// `counts` keeps.
fn readings(
    inputs: &AccountsInputs,
    provider: Provider,
    account: &Account,
    counts: impl Fn(&MachineFacts) -> bool,
) -> RateLimits {
    let mut readings: Vec<_> = inputs
        .machines
        .iter()
        .filter(|machine| counts(machine))
        .flat_map(|machine| &machine.accounts)
        .filter(|(each, kind, ..)| *each == provider && kind == account)
        .flat_map(|(.., limits)| limits.iter().cloned())
        .collect();
    readings.sort_by_key(|reading| reading.saved_at);
    readings.into_iter().collect()
}

/// Whether a Machine `counts` keeps is reading `account`'s usage.
fn being_read(inputs: &AccountsInputs, provider: Provider, account: &Account, counts: impl Fn(&MachineFacts) -> bool) -> bool {
    inputs
        .machines
        .iter()
        .filter(|machine| counts(machine))
        .any(|machine| machine.reading.iter().any(|(each, kind)| *each == provider && kind == account))
}

/// Where a held account stands on `machine`.
fn held_standing(machine: &MachineFacts, id: &AccountId, now_ms: i64) -> Standing {
    let (tone, status): (Tone, SharedString) = if !machine.reachable {
        (Tone::Quiet, "Not reachable".into())
    } else {
        match machine.held.iter().find(|held| &held.id == id) {
            Some(held) => match held.status {
                WireHeldStatus::Active => (Tone::Good, "Signed in".into()),
                WireHeldStatus::Expiring => {
                    let days = ((held.expires_ms - now_ms).max(0) + DAY_MS - 1) / DAY_MS;
                    let days = if days == 1 { "1 day".to_string() } else { format!("{days} days") };
                    (Tone::Warn, format!("Token expires in {days}").into())
                }
                WireHeldStatus::Expired => (Tone::Bad, "Expired".into()),
                WireHeldStatus::Unknown => (Tone::Quiet, "Unknown".into()),
            },
            None => match &machine.failure {
                Some(failure) => (Tone::Bad, failure.clone()),
                None => (Tone::Quiet, "Not here yet".into()),
            },
        }
    };
    Standing {
        name: machine.name.clone(),
        tone,
        status,
        why: None,
        sign_in: None,
    }
}

/// Where a self-hosted server stands on `machine`, which holds it, is yet
/// to (and why it could not be given it, when it says), or must be updated
/// first.
fn served_standing(machine: &MachineFacts, there: Option<EndpointThere>) -> Standing {
    let (tone, status, why) = match there {
        _ if !machine.reachable => (Tone::Quiet, "Not reachable", None),
        Some(EndpointThere::Held) => (Tone::Good, "Ready", None),
        Some(EndpointThere::Lacking) => (Tone::Quiet, "Not there yet", machine.failure.clone()),
        Some(EndpointThere::Older) => (Tone::Warn, "Update Ferrite", None),
        None => (Tone::Quiet, "Not known", None),
    };
    Standing {
        name: machine.name.clone(),
        tone,
        status: status.into(),
        why,
        sign_in: None,
    }
}

/// Where a provider's CLI sign-in stands on `machine`, for the row of the
/// name `name`, or of every name.
fn cli_standing(machine: &MachineFacts, provider: Provider, name: Option<&str>) -> Standing {
    let standing = |tone, status: &str| Standing {
        name: machine.name.clone(),
        tone,
        status: status.to_string().into(),
        why: None,
        sign_in: None,
    };
    if !machine.reachable {
        return standing(Tone::Quiet, "Not reachable");
    }
    let sign_in = machine
        .sign_ins
        .iter()
        .find(|(each, _)| *each == provider)
        .map(|(_, sign_in)| *sign_in);
    let reported = cli_label(machine, provider).and_then(|label| label.name);
    match (sign_in, name, reported) {
        (Some(SignIn::SignedOut), ..) => Standing {
            sign_in: Some((machine.key, provider)),
            ..standing(Tone::Bad, "Signed out")
        },
        (Some(SignIn::Expired), ..) => Standing {
            sign_in: Some((machine.key, provider)),
            ..standing(Tone::Bad, "Expired")
        },
        (_, Some(name), Some(reported)) if name != reported => {
            standing(Tone::Quiet, &format!("Signed in as {reported}"))
        }
        (_, _, Some(_)) | (Some(SignIn::SignedIn), ..) => standing(Tone::Good, "Signed in"),
        (Some(SignIn::Checking), ..) => standing(Tone::Quiet, "Checking\u{2026}"),
        (Some(SignIn::Unknown) | None, ..) => standing(Tone::Quiet, "Not known"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_client::cockpit::EndpointHome;
    use ferrite_core::account::{Held, Record, Token};
    use ferrite_core::RateLimitWindow;
    use ferrite_ui::testing::{click, mount, record, shows, Heard};
    use gpui::prelude::*;
    use gpui::{div, px, Entity, FocusHandle, TestAppContext, VisualTestContext};

    /// The Settings sheet's part in it: the Accounts page, drawn as the app
    /// draws the sheet (`ferrite_frame`).
    struct Host {
        page: Entity<AccountsView>,
        focus: FocusHandle,
    }

    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let page = self.page.update(cx, |page, cx| page.page(cx));
            let sheet = ferrite_ui::frame::SettingsSheet {
                pages: vec![settings::Page {
                    key: settings::PageKey::Accounts,
                    body: settings::Body::Accounts(page),
                    scope: None,
                }],
                selected: settings::PageKey::Accounts,
                focus: self.focus.clone(),
                select: Rc::new(|_, _, _| {}),
                step: Box::new(|_, _, _| {}),
            };
            let drawn = ferrite_ui::frame::active().settings(sheet, window, cx);
            div()
                .size_full()
                .relative()
                .child(ferrite_ui::sheet::veil().child(drawn.card))
        }
    }

    /// The accounts as the window keeps them.
    struct Kept(AccountsInputs);

    fn now_s() -> u64 {
        ferrite_core::clock::system_time()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn label(name: Option<&str>) -> AccountLabel {
        AccountLabel {
            name: name.map(str::to_string),
            plan: name.map(|_| "Max".to_string()),
        }
    }

    fn held(id: &str, made_ms: i64) -> Record {
        Record {
            id: AccountId::new(id),
            changed_ms: made_ms,
            held: Some(Held::Token(Token {
                provider: Provider::Claude,
                label: AccountLabel::default(),
                made_ms,
            })),
        }
    }

    fn holding(id: &str, status: WireHeldStatus) -> WireHeldAccount {
        WireHeldAccount {
            id: AccountId::new(id),
            provider: Provider::Claude,
            label: AccountLabel::default(),
            made_ms: 1,
            expires_ms: (now_s() as i64 + 9 * 86_400) * 1000,
            status,
            changed_ms: None,
        }
    }

    fn weekly(used: f32) -> RateLimits {
        RateLimits::from([RateLimitWindow {
            saved_at: Some(now_s() - 120),
            ..RateLimitWindow::new(LimitWindow::weekly(), used, None)
        }])
    }

    fn machine(name: &str, here: bool) -> MachineFacts {
        MachineFacts {
            key: MachineId::mint(),
            name: name.to_string().into(),
            here,
            reachable: true,
            held: vec![holding("work", WireHeldStatus::Active), holding("spare", WireHeldStatus::Active)],
            accounts: Vec::new(),
            reading: Vec::new(),
            sign_ins: Provider::ALL.map(|provider| (provider, SignIn::SignedIn)).to_vec(),
            failure: None,
        }
    }

    /// Two held Claude accounts, `work@example.com` (active, 93% of its
    /// week) and one with no name or reading yet, on this computer and
    /// `box`, where Codex is signed out.
    fn two() -> AccountsInputs {
        let mut set = AccountSet::default();
        set.apply(held("work", 1));
        set.apply(held("spare", 2));
        set.activate(Provider::Claude, Account::Held(AccountId::new("work")), 3);
        let mut here = machine("This computer", true);
        let work = Account::Held(AccountId::new("work"));
        here.accounts
            .push((Provider::Claude, work, label(Some("work@example.com")), weekly(0.93)));
        let mut away = machine("box", false);
        away.sign_ins = vec![(Provider::Codex, SignIn::SignedOut)];
        AccountsInputs {
            set,
            machines: vec![here, away],
            endpoints: Vec::new(),
        }
    }

    /// A self-hosted server called `name`, added `made_ms`, serving
    /// `models`, standing on `machines` as each says.
    fn server(name: &str, made_ms: i64, models: &[&str], machines: Vec<(MachineId, EndpointThere)>) -> SharedEndpoint {
        SharedEndpoint {
            name: ferrite_core::endpoint::EndpointName::parse(name).unwrap(),
            endpoint: ferrite_core::endpoint::Endpoint {
                address: ferrite_core::endpoint::Address::parse("http://100.64.0.7:8080").unwrap(),
                models: models.iter().map(|model| model.to_string()).collect(),
                context: None,
                made_ms,
                home: ferrite_core::server::ServerId::new("0123456789abcdef0123456789abcdef"),
            },
            home: machines.first().map(|(machine, _)| EndpointHome {
                machine: *machine,
                hosting: ferrite_core::endpoint::Hosting::default(),
                reported: Default::default(),
                resting: None,
            }),
            machines,
        }
    }

    /// `two()` and two servers: `gpu`, older, held on this computer and
    /// lacking on `box`, which could not be given it; and `studio`.
    fn with_servers() -> AccountsInputs {
        let mut inputs = two();
        let (here, away) = (inputs.machines[0].key, inputs.machines[1].key);
        inputs.machines[1].failure = Some("box refused the key".into());
        let mut gpu = server(
            "gpu",
            1,
            &["Qwen4-35B-A3B", "Qwen/Qwen3-Coder-30B"],
            vec![(here, EndpointThere::Held), (away, EndpointThere::Lacking)],
        );
        gpu.endpoint.context = Some(131_072);
        let studio = server("studio", 2, &["llama-4"], vec![(here, EndpointThere::Held), (away, EndpointThere::Older)]);
        inputs.endpoints = vec![studio, gpu];
        inputs
    }

    fn open(inputs: AccountsInputs, cx: &mut TestAppContext) -> (Entity<Host>, Entity<Kept>, &mut VisualTestContext) {
        ferrite_ui::frame::install(ferrite_frame::Frame { menus: Vec::new });
        let kept = cx.new(|_| Kept(inputs));
        let source = Source::of(&kept, |kept: &Kept, _: &(), _| Some(kept.0.clone()));
        let (host, cx) = mount(cx, move |_, cx| Host {
            page: cx.new(|_| AccountsView::new(source)),
            focus: cx.focus_handle(),
        });
        cx.simulate_resize(gpui::size(px(1000.), px(700.)));
        cx.run_until_parked();
        (host, kept, cx)
    }

    fn heard(host: &Entity<Host>, cx: &mut VisualTestContext) -> Heard<AccountsEvent> {
        let page = host.read_with(cx, |host, _| host.page.clone());
        record(cx, &page, |event: &AccountsEvent| event.clone())
    }

    /// The words drawn as `selector`.
    fn text(cx: &mut VisualTestContext, selector: &str) -> String {
        cx.update(|window, _| window.debug_text(selector))
            .unwrap_or_default()
            .join(" ")
    }

    fn keep(kept: &Entity<Kept>, cx: &mut VisualTestContext, change: impl FnOnce(&mut AccountsInputs)) {
        kept.update(cx, |kept, cx| {
            change(&mut kept.0);
            cx.notify();
        });
        cx.run_until_parked();
    }

    /// A row per account, grouped by provider: Claude's held accounts by
    /// name or a stand-in, then its sign-in; each other provider's sign-in.
    /// The active one is ticked, and a week past 80% is said in the row.
    #[gpui::test]
    fn each_account_is_a_row_under_its_provider(cx: &mut TestAppContext) {
        let (_host, _kept, cx) = open(two(), cx);
        assert!(text(cx, "account-row-claude-0").starts_with("work@example.com"));
        assert_eq!(text(cx, "account-tight-claude-0"), "93%");
        assert_eq!(text(cx, "account-row-claude-1"), "Account spar");
        assert_eq!(text(cx, "account-row-claude-2"), "CLI sign-in");
        assert!(!shows(cx, "account-row-claude-3"));
        for provider in ["codex", "grok", "gemini"] {
            assert_eq!(text(cx, &format!("account-row-{provider}-0")), "CLI sign-in");
            assert!(shows(cx, &format!("account-add-{provider}")));
        }
        assert!(shows(cx, "account-active-claude-0"));
        assert!(!shows(cx, "account-active-claude-1"));
        assert!(!shows(cx, "account-tight-claude-1"));
        assert!(shows(cx, "account-active-codex-0"), "Codex runs on its sign-in");
    }

    /// The name the operator typed as the account was added wins over one
    /// a Session reports; the plan reported shows beside it.
    #[gpui::test]
    fn a_typed_name_wins_over_a_reported_one(cx: &mut TestAppContext) {
        let mut inputs = two();
        let mut work = held("work", 1);
        if let Some(Held::Token(held)) = &mut work.held {
            held.label.name = Some("Work Max".into());
        }
        work.changed_ms = 5;
        inputs.set.apply(work);
        let (_host, kept, cx) = open(inputs, cx);
        assert!(text(cx, "account-row-claude-0").starts_with("Work Max"), "{}", text(cx, "account-row-claude-0"));
        assert_eq!(text(cx, "account-name"), "Work Max");
        let listed = listed(&kept.read_with(cx, |kept, _| kept.0.clone()), ferrite_core::clock::system_time());
        assert_eq!(listed[0].plan.as_deref(), Some("Max"), "the plan its Session reported");
    }

    /// A Server's id names its account by its random part, not its provider.
    #[test]
    fn a_stand_in_is_named_from_the_random_part_of_its_id() {
        assert_eq!(stand_in(&AccountId::new("claude-3f9a01bc2d4e")), "Account 3f9a");
        assert_eq!(stand_in(&AccountId::new("spare")), "Account spar");
    }

    /// Make active says so to the window; once the set has it, the tick
    /// moves and the account reads as active.
    #[gpui::test]
    fn make_active_asks_the_window_and_the_tick_follows(cx: &mut TestAppContext) {
        let (host, kept, cx) = open(two(), cx);
        let heard = heard(&host, cx);
        assert!(shows(cx, "account-is-active"), "the first row is selected, and active");
        click(cx, "account-row-claude-1");
        assert_eq!(text(cx, "account-name"), "Account spar");
        assert!(!shows(cx, "account-is-active"));
        click(cx, "account-make-active");
        let spare = Account::Held(AccountId::new("spare"));
        assert_eq!(heard.take(), [AccountsEvent::Activate(Provider::Claude, spare.clone())]);

        keep(&kept, cx, |inputs| {
            inputs.set.activate(Provider::Claude, spare, 4);
        });
        assert!(shows(cx, "account-is-active"));
        assert!(!shows(cx, "account-make-active"));
        assert!(shows(cx, "account-active-claude-1"));
        assert!(!shows(cx, "account-active-claude-0"), "one active account a provider");
    }

    /// Remove asks in the account's own head first; Cancel removes nothing
    /// and only the confirm says it to the window. A CLI sign-in has no
    /// menu.
    #[gpui::test]
    fn remove_asks_first(cx: &mut TestAppContext) {
        let (host, _kept, cx) = open(two(), cx);
        let heard = heard(&host, cx);
        click(cx, "account-row-claude-1");
        click(cx, "account-menu");
        click(cx, "account-remove");
        assert!(heard.take().is_empty(), "Remove alone removes nothing");
        assert_eq!(text(cx, "account-remove-confirm"), "Remove");
        click(cx, "account-remove-cancel");
        assert!(!shows(cx, "account-remove-confirm"));
        assert!(heard.take().is_empty(), "Cancel removes nothing");

        click(cx, "account-menu");
        click(cx, "account-remove");
        click(cx, "account-remove-confirm");
        assert_eq!(heard.take(), [AccountsEvent::Remove(AccountId::new("spare"))]);

        click(cx, "account-row-claude-2");
        assert!(!shows(cx, "account-menu"), "a CLI sign-in is not Ferrite's to remove");
    }

    /// An account with a reading says how long ago it was read, with each
    /// window's share; one with none says so, with no meters.
    #[gpui::test]
    fn usage_says_not_reported_with_no_reading(cx: &mut TestAppContext) {
        let (_host, _kept, cx) = open(two(), cx);
        assert_eq!(text(cx, "account-usage-read"), "Read 2m ago");
        assert!(text(cx, "account-usage-weekly").contains("93%"));
        assert!(!shows(cx, "account-usage-5-hour"), "no 5-hour reading, no 5-hour meter");
        click(cx, "account-row-claude-1");
        assert_eq!(text(cx, "account-usage-read"), "Not reported");
        assert!(!shows(cx, "account-usage-weekly"));
    }

    /// An account with no reading whose usage a Machine is reading says so
    /// until the reading comes, or the read ends with none.
    #[gpui::test]
    fn usage_says_reading_while_a_machine_reads_it(cx: &mut TestAppContext) {
        let (_host, kept, cx) = open(two(), cx);
        click(cx, "account-row-claude-1");
        let spare = (Provider::Claude, Account::Held(AccountId::new("spare")));
        keep(&kept, cx, |inputs| inputs.machines[1].reading.push(spare.clone()));
        assert_eq!(text(cx, "account-usage-read"), "Reading\u{2026}");
        keep(&kept, cx, |inputs| inputs.machines[1].reading.clear());
        assert_eq!(text(cx, "account-usage-read"), "Not reported");
    }

    /// Each Machine says where the account stands there; a computer whose
    /// CLI is signed out offers its sign-in, which the window is asked for.
    #[gpui::test]
    fn a_signed_out_computer_offers_sign_in(cx: &mut TestAppContext) {
        let mut inputs = two();
        inputs.machines[1].held[0].status = WireHeldStatus::Expiring;
        let away = inputs.machines[1].key;
        let (host, kept, cx) = open(inputs, cx);
        let heard = heard(&host, cx);
        assert_eq!(text(cx, "account-machine-status-0"), "Signed in");
        assert_eq!(text(cx, "account-machine-status-1"), "Token expires in 9 days");

        click(cx, "account-row-codex-0");
        assert_eq!(text(cx, "account-machine-status-0"), "Signed in");
        assert!(!shows(cx, "account-sign-in-0"));
        assert_eq!(text(cx, "account-machine-status-1"), "Signed out");
        click(cx, "account-sign-in-1");
        assert_eq!(heard.take(), [AccountsEvent::SignIn(away, Provider::Codex)]);

        keep(&kept, cx, |inputs| inputs.machines[1].reachable = false);
        assert_eq!(text(cx, "account-machine-status-1"), "Not reachable");
        assert!(!shows(cx, "account-sign-in-1"));
    }

    /// A CLI whose sign-in expired says so and offers to sign in.
    #[gpui::test]
    fn an_expired_sign_in_offers_sign_in(cx: &mut TestAppContext) {
        let mut inputs = two();
        inputs.machines[1].sign_ins = vec![(Provider::Codex, SignIn::Expired)];
        let away = inputs.machines[1].key;
        let (host, _kept, cx) = open(inputs, cx);
        let heard = heard(&host, cx);
        click(cx, "account-row-codex-0");
        assert_eq!(text(cx, "account-machine-status-1"), "Expired");
        assert!(!shows(cx, "account-usage-read"), "its Machine says why");
        click(cx, "account-sign-in-1");
        assert_eq!(heard.take(), [AccountsEvent::SignIn(away, Provider::Codex)]);
    }

    /// Claude's `+` adds an account; another provider's signs its CLI in
    /// on this computer, the way it is switched for now.
    #[gpui::test]
    fn the_plus_adds_or_signs_in(cx: &mut TestAppContext) {
        let inputs = two();
        let here = inputs.machines[0].key;
        let (host, _kept, cx) = open(inputs, cx);
        let heard = heard(&host, cx);
        click(cx, "account-add-claude");
        click(cx, "account-add-gemini");
        assert_eq!(
            heard.take(),
            [AccountsEvent::Add, AccountsEvent::SignIn(here, Provider::Gemini)]
        );
    }

    /// Claude's sign-in is one row per name it reports, its usage the
    /// newest reading among the computers signed in as that name.
    #[test]
    fn claudes_sign_in_is_a_row_per_name() {
        let now = ferrite_core::clock::system_time();
        let mut inputs = two();
        let reading = |used, ago| {
            RateLimits::from([RateLimitWindow {
                saved_at: Some(now_s() - ago),
                ..RateLimitWindow::new(LimitWindow::five_hour(), used, None)
            }])
        };
        inputs.machines[0]
            .accounts
            .push((Provider::Claude, Account::Cli, label(Some("me@home.example")), reading(0.1, 600)));
        inputs.machines[1]
            .accounts
            .push((Provider::Claude, Account::Cli, label(Some("me@home.example")), reading(0.4, 60)));
        let mut third = machine("studio", false);
        third
            .accounts
            .push((Provider::Claude, Account::Cli, label(Some("studio@work.example")), reading(0.9, 1)));
        inputs.machines.push(third);
        let rows = listed(&inputs, now);
        let cli: Vec<_> = rows.iter().filter(|row| matches!(row.key, Key::Cli(Provider::Claude, _))).collect();
        assert_eq!(cli.len(), 2);
        assert_eq!(cli[0].name, "me@home.example");
        assert_eq!(cli[0].limits.get(&LimitWindow::five_hour()).unwrap().used_fraction, 0.4, "the newer of its two computers'");
        assert_eq!(cli[0].machines[2].status, "Signed in as studio@work.example");
        assert_eq!(cli[1].name, "studio@work.example");
        assert_eq!(cli[1].machines[2].status, "Signed in");
    }

    /// The servers are a group of their own under the providers, oldest
    /// first, each with how many models it serves; with none, the group is
    /// its head and its `+`, which asks for the sheet.
    #[gpui::test]
    fn servers_are_a_group_of_their_own(cx: &mut TestAppContext) {
        let (host, kept, cx) = open(two(), cx);
        let heard = heard(&host, cx);
        assert!(shows(cx, "account-add-self-hosted"));
        assert!(!shows(cx, "account-row-self-hosted-0"));
        click(cx, "account-add-self-hosted");
        assert_eq!(heard.take(), [AccountsEvent::AddEndpoint]);

        keep(&kept, cx, |inputs| *inputs = with_servers());
        assert!(text(cx, "account-row-self-hosted-0").starts_with("gpu"));
        assert_eq!(text(cx, "account-models-self-hosted-0"), "2");
        assert!(text(cx, "account-row-self-hosted-1").starts_with("studio"));
        assert_eq!(text(cx, "account-models-self-hosted-1"), "1");
        assert!(!shows(cx, "account-active-self-hosted-0"), "nobody makes a server active");
    }

    /// A server's detail: where it answers, its context window, each model
    /// as the server names it, and how it stands on each Machine, with why
    /// it is not there yet under the pointer. It has no Make active and no
    /// usage.
    #[gpui::test]
    fn a_servers_detail_says_where_it_answers_and_what_it_serves(cx: &mut TestAppContext) {
        let (_host, _kept, cx) = open(with_servers(), cx);
        click(cx, "account-row-self-hosted-0");
        assert_eq!(text(cx, "account-name"), "gpu");
        assert_eq!(text(cx, "endpoint-address"), "http://100.64.0.7:8080");
        assert_eq!(text(cx, "endpoint-context"), "131,072 tokens");
        assert_eq!(text(cx, "endpoint-model-0"), "Qwen4-35B-A3B");
        assert_eq!(text(cx, "endpoint-model-1"), "Qwen/Qwen3-Coder-30B");
        assert_eq!(text(cx, "account-machine-status-0"), "Ready");
        assert_eq!(text(cx, "account-machine-status-1"), "Not there yet");
        assert!(shows(cx, "account-machine-why-1"), "why, under the pointer");
        assert!(!shows(cx, "account-make-active") && !shows(cx, "account-is-active"));
        assert!(!shows(cx, "account-usage-read"));

        click(cx, "account-row-self-hosted-1");
        assert!(!shows(cx, "endpoint-context"), "no context window given, none said");
        assert_eq!(text(cx, "account-machine-status-1"), "Update Ferrite");
        assert!(!shows(cx, "account-machine-why-1"));
    }

    /// A server's facts follow where it lives: the computer it was added
    /// on, by name, and how that computer hosts it, each fact only with a
    /// value; a start command whole under the pointer. Its menu offers
    /// Edit first, then Refresh models, then Remove. A server whose
    /// computer the window does not reach says so, and offers only Remove.
    #[gpui::test]
    fn a_servers_facts_follow_its_home(cx: &mut TestAppContext) {
        let mut inputs = with_servers();
        let away = inputs.machines[1].key;
        let studio = &mut inputs.endpoints[0];
        studio.home = Some(EndpointHome {
            machine: away,
            hosting: ferrite_core::endpoint::Hosting::parse(Some(2), Some("qwen4 start --port 8080"), Some("qwen4 stop"), Some(10)).unwrap(),
            reported: Default::default(),
            resting: None,
        });
        let (host, kept, cx) = open(inputs, cx);
        let heard = heard(&host, cx);

        click(cx, "account-row-self-hosted-0");
        assert_eq!(text(cx, "endpoint-computer"), "This computer");
        for absent in ["endpoint-slots", "endpoint-starts", "endpoint-stops"] {
            assert!(!shows(cx, absent), "{absent}: not hosted, not said");
        }

        click(cx, "account-row-self-hosted-1");
        assert_eq!(text(cx, "endpoint-computer"), "box");
        assert_eq!(text(cx, "endpoint-slots"), "2");
        assert_eq!(text(cx, "endpoint-starts"), "qwen4 start --port 8080");
        assert_eq!(text(cx, "endpoint-stops"), "10 min idle");
        let order: Vec<f32> = ["endpoint-address", "endpoint-computer", "endpoint-slots", "endpoint-starts", "endpoint-stops"]
            .map(|fact| f32::from(cx.debug_bounds(fact).unwrap().top()))
            .to_vec();
        assert!(order.is_sorted(), "top to bottom: {order:?}");
        click(cx, "account-menu");
        let top = |cx: &mut VisualTestContext, item| f32::from(cx.debug_bounds(item).unwrap().top());
        let order = [top(cx, "endpoint-edit"), top(cx, "endpoint-refresh"), top(cx, "account-remove")];
        assert!(order.is_sorted(), "Edit first: {order:?}");
        click(cx, "endpoint-edit");
        assert_eq!(heard.take(), [AccountsEvent::EditEndpoint(AccountId::new("studio"))]);
        assert!(!shows(cx, "account-remove"), "the menu shut");

        keep(&kept, cx, |inputs| {
            inputs.endpoints[0].home = None;
        });
        assert_eq!(text(cx, "endpoint-computer"), "Not connected");
        click(cx, "account-menu");
        assert!(!shows(cx, "endpoint-refresh") && !shows(cx, "endpoint-edit"), "asked and changed only where it lives");
        assert!(shows(cx, "account-remove"), "removed from anywhere");
    }

    /// A context window or slots the operator left blank show as the
    /// server said them, in the rows typed ones take; typed ones win.
    #[gpui::test]
    fn a_servers_own_context_window_and_slots_show_when_none_was_typed(cx: &mut TestAppContext) {
        let mut inputs = with_servers();
        let reported = ferrite_core::endpoint::Reported {
            context: Some(32_768),
            slots: std::num::NonZeroU32::new(1),
            ..Default::default()
        };
        for server in &mut inputs.endpoints {
            server.home.as_mut().unwrap().reported = reported;
        }
        let (_host, _kept, cx) = open(inputs, cx);

        click(cx, "account-row-self-hosted-1");
        assert_eq!(text(cx, "endpoint-context"), "32,768 tokens", "none typed: the server's");
        assert_eq!(text(cx, "endpoint-slots"), "1");

        click(cx, "account-row-self-hosted-0");
        assert_eq!(text(cx, "endpoint-context"), "131,072 tokens", "the operator's wins");
    }

    /// Refresh models asks the window, works where the models are until it
    /// says how it went, and keeps the row selected; a failure is said in
    /// its words under the models. Remove asks first, as an account's does.
    #[gpui::test]
    fn refresh_works_where_the_models_are_and_says_why_it_failed(cx: &mut TestAppContext) {
        let (host, _kept, cx) = open(with_servers(), cx);
        let heard = heard(&host, cx);
        click(cx, "account-row-self-hosted-0");
        click(cx, "account-menu");
        click(cx, "endpoint-refresh");
        let gpu = AccountId::new("gpu");
        assert_eq!(heard.take(), [AccountsEvent::Refresh(gpu.clone())]);
        assert!(shows(cx, "endpoint-models-refreshing"));

        let page = host.read_with(cx, |host, _| host.page.clone());
        page.update(cx, |page, cx| page.refreshed(gpu.clone(), Some("gpu did not answer".into()), cx));
        cx.run_until_parked();
        assert!(!shows(cx, "endpoint-models-refreshing"));
        assert_eq!(text(cx, "endpoint-refused"), "gpu did not answer");
        assert_eq!(text(cx, "account-name"), "gpu", "the row stays selected");

        click(cx, "account-menu");
        click(cx, "account-remove");
        assert!(heard.take().is_empty(), "Remove alone removes nothing");
        click(cx, "account-remove-confirm");
        assert_eq!(heard.take(), [AccountsEvent::Remove(gpu)]);
    }

    /// `gpu`'s home, as the test changes it.
    fn gpu_home(inputs: &mut AccountsInputs) -> &mut EndpointHome {
        let gpu = inputs.endpoints.iter_mut().find(|server| server.name.as_str() == "gpu").unwrap();
        gpu.home.as_mut().unwrap()
    }

    /// Where the home says a server can be unloaded, its card has "Free
    /// the GPU when idle" and its minutes in place of commands: a flip asks
    /// the window at once to host it so, or no longer, holds its new place
    /// until the home says so, and says a refusal. A server that cannot be
    /// unloaded has none.
    #[gpui::test]
    fn a_server_that_unloads_frees_its_gpu_with_one_switch(cx: &mut TestAppContext) {
        let mut inputs = with_servers();
        gpu_home(&mut inputs).reported.unloads = true;
        let (host, kept, cx) = open(inputs, cx);
        let heard = heard(&host, cx);
        let gpu = AccountId::new("gpu");
        click(cx, "account-row-self-hosted-1");
        assert!(!shows(cx, "endpoint-frees"), "studio cannot be unloaded");

        click(cx, "account-row-self-hosted-0");
        assert_eq!(text(cx, "endpoint-frees-after"), "after 10 min");
        click(cx, "endpoint-frees");
        let freed = Hosting::unloading(None, Some(10)).unwrap();
        assert_eq!(heard.take(), [AccountsEvent::SetHosting(gpu.clone(), freed.clone())]);
        click(cx, "endpoint-frees");
        assert!(heard.take().is_empty(), "one change at a time");

        keep(&kept, cx, |inputs| gpu_home(inputs).hosting = Hosting::unloading(Some(2), Some(15)).unwrap());
        assert_eq!(text(cx, "endpoint-frees-after"), "after 15 min");
        for absent in ["endpoint-starts", "endpoint-stops"] {
            assert!(!shows(cx, absent), "{absent}: no commands");
        }
        click(cx, "endpoint-frees");
        let kept_slots = Hosting::parse(Some(2), None, None, None).unwrap();
        assert_eq!(heard.take(), [AccountsEvent::SetHosting(gpu.clone(), kept_slots)], "its slots kept");
        let page = host.read_with(cx, |host, _| host.page.clone());
        page.update(cx, |page, cx| page.hosted(gpu.clone(), Some("gpu did not answer".into()), cx));
        cx.run_until_parked();
        assert_eq!(text(cx, "endpoint-refused"), "gpu did not answer");
        click(cx, "endpoint-frees");
        assert_eq!(heard.take().len(), 1, "flipped again once refused");
    }

    /// The card says when the server is rested, counting down to the
    /// moment its home sent: in use, `Frees the GPU in 6 min` and `GPU
    /// freed`, or `Stops in 6 min` and `Stopped` for a stop command; nothing
    /// when nothing is known, nor for a server nothing rests.
    #[gpui::test]
    fn a_server_says_when_its_gpu_is_freed(cx: &mut TestAppContext) {
        let clock = ferrite_core::clock::ThreadFixture::install(ferrite_core::clock::now());
        let now_ms = || ferrite_core::clock::system_time().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;
        let mut inputs = with_servers();
        gpu_home(&mut inputs).hosting = Hosting::unloading(None, Some(10)).unwrap();
        let (_host, kept, cx) = open(inputs, cx);
        click(cx, "account-row-self-hosted-0");
        assert!(!shows(cx, "endpoint-rest"), "nothing known");

        let tell = |cx: &mut VisualTestContext, hosting: Hosting, resting: Option<Resting>| {
            keep(&kept, cx, |inputs| {
                let home = gpu_home(inputs);
                (home.hosting, home.resting) = (hosting, resting);
            });
            shows(cx, "endpoint-rest").then(|| text(cx, "endpoint-rest"))
        };
        let freed = || Hosting::unloading(None, Some(10)).unwrap();
        let stopped = || Hosting::parse(None, Some("qwen4 start"), Some("qwen4 stop"), Some(10)).unwrap();
        let due = Some(Resting::Due { at_ms: now_ms() + 330_000 });
        assert_eq!(tell(cx, freed(), Some(Resting::InUse)).as_deref(), Some("In use"));
        assert_eq!(tell(cx, freed(), due).as_deref(), Some("Frees the GPU in 6 min"));
        clock.advance(Duration::from_secs(31));
        cx.executor().advance_clock(Duration::from_secs(31));
        cx.run_until_parked();
        assert_eq!(text(cx, "endpoint-rest"), "Frees the GPU in 5 min", "the window counts down itself");
        assert_eq!(tell(cx, freed(), Some(Resting::Rested)).as_deref(), Some("GPU freed"));
        assert_eq!(tell(cx, stopped(), due).as_deref(), Some("Stops in 5 min"));
        assert_eq!(tell(cx, stopped(), Some(Resting::Rested)).as_deref(), Some("Stopped"));
        assert_eq!(tell(cx, stopped(), Some(Resting::Unknown)), None, "a state this build does not know");
        assert_eq!(tell(cx, Hosting::default(), Some(Resting::InUse)), None, "nothing rests it");
    }

    /// A server just added is selected as soon as the set lists it.
    #[gpui::test]
    fn a_server_just_added_is_selected_once_listed(cx: &mut TestAppContext) {
        let (host, kept, cx) = open(two(), cx);
        let page = host.read_with(cx, |host, _| host.page.clone());
        page.update(cx, |page, cx| page.select_endpoint(AccountId::new("gpu"), cx));
        cx.run_until_parked();
        assert_eq!(text(cx, "account-name"), "work@example.com", "not listed yet");
        keep(&kept, cx, |inputs| *inputs = with_servers());
        assert_eq!(text(cx, "account-name"), "gpu");
    }

    /// The usage card's choices are subscriptions and a sign-in, never a
    /// server: a Thread runs on one by its model alone.
    #[test]
    fn no_server_is_an_account_to_run_on() {
        let inputs = with_servers();
        let machine = inputs.machines[0].key;
        let now = ferrite_core::clock::system_time();
        let accounts: Vec<Account> = runnable(&inputs, Provider::Claude, machine, now)
            .into_iter()
            .map(|each| each.account)
            .collect();
        assert_eq!(
            accounts,
            [
                Account::Held(AccountId::new("work")),
                Account::Held(AccountId::new("spare")),
                Account::Cli
            ]
        );
    }

    #[test]
    fn a_context_window_is_grouped_in_thousands() {
        assert_eq!(tokens(131_072), "131,072 tokens");
        assert_eq!(tokens(8_192), "8,192 tokens");
        assert_eq!(tokens(512), "512 tokens");
        assert_eq!(tokens(1_048_576), "1,048,576 tokens");
    }
}

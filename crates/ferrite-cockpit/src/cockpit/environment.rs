//! Settings against the machine each value belongs to. The window's own
//! preferences (text size, sounds, the sidebar) live in this computer's
//! `settings.json`. A Server's defaults — how its Sessions ask for
//! permission, its Factory's limit, its follow-up suggestions — and its
//! provider CLIs belong to the machine the Server runs on. Settings edits
//! one machine's at a time, its page's own state (`Environment::machine`):
//! this computer's from its file, another machine's through its Server
//! (`Op::ServerDefaults`, `Op::Cli`), showing the file's own answer, never
//! this computer's. Another machine's CLI that is not signed in is signed
//! in there, from here (`Op::SignIn`, ADR 0051). Whether each CLI is signed
//! in is asked of every machine, for Settings › Accounts (ADR 0055).

use super::*;
use ferrite_client::cockpit::ServerState;
use ferrite_core::protocol::{CliAction, CliBinary, Done, SignInStep};
use ferrite_core::settings::ServerDefaults;
use ferrite_settings::accounts::SignIn;
use ferrite_settings::sign_in::{SignInEvent, SignInView};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::OnceLock;

type Answer<T> = Receiver<std::io::Result<T>>;

#[derive(Default)]
pub(crate) struct MachineDefaults {
    cached: HashMap<MachineId, ServerDefaults>,
    reading: HashMap<MachineId, Answer<ServerDefaults>>,
    attached: HashSet<MachineId>,
    sync_status: HashMap<String, setup_sync::Status>,
}

/// The machine Settings edits, what the window has asked of it and not yet
/// heard, and the defaults and CLI versions it last heard.
#[derive(Default)]
pub(crate) struct Environment {
    /// The machine Settings' defaults and CLIs are about, as Connections
    /// opened it; `None` is this computer (`CockpitView::settings_machine`).
    machine: Option<MachineId>,
    /// The machine's defaults as its own `settings.json` last said, kept
    /// only for a machine other than this computer: this computer's are the
    /// window's.
    /// Edits show at once; the Server's reread replaces them when the last
    /// write lands.
    pub(super) defaults: Option<ServerDefaults>,
    /// Why the machine's defaults could not be read, or an edit written.
    pub(super) defaults_error: Option<DefaultsTrouble>,
    defaults_asked: Vec<DefaultsAsk>,
    versions: Option<Answer<Done>>,
    check: Option<Answer<Done>>,
    updates: Vec<(Provider, Answer<Done>)>,
    /// Whether each CLI is signed in, asked of each machine.
    sign_ins: SignIns,
    /// The CLIs' versions as the machine last said (`--version`), for
    /// Settings › About, in `Provider::ALL` order.
    pub(super) cli_versions: Option<[SharedString; Provider::ALL.len()]>,
    machine_defaults: MachineDefaults,
}

impl Environment {
    /// Settings edits `machine` from now: what was asked of the one before
    /// and heard from it is forgotten, but for what every machine said.
    fn edit(&mut self, machine: MachineId) {
        let machine_defaults = std::mem::take(&mut self.machine_defaults);
        let sign_ins = std::mem::take(&mut self.sign_ins);
        *self = Self {
            machine: Some(machine),
            machine_defaults,
            sign_ins,
            ..Self::default()
        };
    }
}

/// Whether each machine's CLIs are signed in: the asks out, and what each
/// last said.
#[derive(Default)]
pub(crate) struct SignIns {
    asked: Vec<(MachineId, Provider, Answer<Done>)>,
    said: HashMap<(MachineId, Provider), SignIn>,
}

impl SignIns {
    /// Whether `provider`'s CLI on `machine` is signed in, as far as the
    /// window knows; `None` until it is asked.
    pub(super) fn of(&self, machine: MachineId, provider: Provider) -> Option<SignIn> {
        self.said.get(&(machine, provider)).copied()
    }
}

/// What went wrong with the machine's defaults: a read that never
/// landed, or an edit the machine refused. A read that lands clears only
/// the first, so a refused edit stays shown beside the values read back.
pub(super) enum DefaultsTrouble {
    Unread(SharedString),
    Unsaved(SharedString),
}

/// A read or a write of the machine's defaults, out and not yet answered.
struct DefaultsAsk {
    answer: Answer<ServerDefaults>,
    write: bool,
}

/// The CLIs' line in Settings › About: the copy that answers, and where.
fn cli_line(binary: Option<&CliBinary>) -> SharedString {
    match binary {
        Some(found) => format!("{} · {}", found.version, found.path.display()).into(),
        None => "not found on PATH or in the usual install directories".into(),
    }
}

impl CockpitView {
    /// The machine Settings' defaults and CLIs are about: the one
    /// Connections opened, while the window holds it; else this computer;
    /// else the first machine the window holds.
    pub(super) fn settings_machine(&self, cx: &gpui::App) -> Option<MachineId> {
        let cockpit = self.cockpit.read(cx);
        self.environment
            .machine
            .filter(|machine| cockpit.machines().any(|held| held == *machine))
            .or(cockpit.start_machine())
    }

    /// Have Settings edit `machine`'s defaults and CLIs: what it heard of
    /// the one before is forgotten, and `machine` asked anew.
    pub(super) fn edit_machine_settings(&mut self, machine: MachineId, cx: &mut Context<Self>) {
        if self.settings_machine(cx) == Some(machine) {
            return;
        }
        self.environment.edit(machine);
        self.ask_server_defaults(cx);
        self.probe_cli_versions(cx);
        self.probe_sign_ins(cx);
        cx.notify();
    }

    /// Where the Sessions Settings is about run, as Settings says it.
    pub(super) fn machine_place(&self, cx: &gpui::App) -> SharedString {
        let Some(machine) = self.settings_machine(cx) else {
            return "No environment selected".into();
        };
        self.place_of(machine, cx)
    }

    /// What Settings' pages about a machine say atop them when it is
    /// another machine: `Applying settings on box`. About this computer,
    /// or with no machine held, nothing.
    pub(super) fn settings_scope(&self, cx: &gpui::App) -> Option<SharedString> {
        let machine = self.settings_machine(cx)?;
        self.elsewhere(machine, cx)
            .then(|| format!("Applying settings on {}", self.machine_place(cx)).into())
    }

    /// Whether Settings is about a machine other than this computer, or
    /// none: with no machine held, this computer's files stand in for
    /// nothing.
    fn settings_elsewhere(&self, cx: &gpui::App) -> bool {
        self.settings_machine(cx)
            .is_none_or(|machine| self.elsewhere(machine, cx))
    }

    /// What the machine's failure reads as (`machines::said`).
    fn said(&self, error: &std::io::Error, cx: &gpui::App) -> SharedString {
        super::machines::said(error, &self.machine_place(cx)).into()
    }

    /// Read the machine's defaults, unless a read is out.
    pub(super) fn ask_server_defaults(&mut self, cx: &mut gpui::App) {
        if self.settings_elsewhere(cx) && self.environment.defaults_asked.is_empty() {
            self.send_defaults(None, cx);
        }
    }

    /// Send a read, or with `set` a write, of the machine's defaults.
    /// Whether it went out.
    fn send_defaults(&mut self, set: Option<ServerDefaults>, cx: &mut gpui::App) -> bool {
        let write = set.is_some();
        let Some(machine) = self.settings_machine(cx) else {
            return false;
        };
        match self
            .cockpit
            .update(cx, |cockpit, _| cockpit.server_defaults(machine, set))
        {
            Ok(answer) => {
                self.environment
                    .defaults_asked
                    .push(DefaultsAsk { answer, write });
                true
            }
            Err(error) => {
                self.defaults_failed(write, self.said(&error, cx));
                false
            }
        }
    }

    /// The defaults Settings shows: this computer's from its own file, or
    /// the machine's once it has said them.
    pub(super) fn shown_defaults(&self, cx: &gpui::App) -> Option<ServerDefaults> {
        if self.settings_elsewhere(cx) {
            self.environment.defaults.clone()
        } else {
            Some(self.prefs.settings.server_defaults())
        }
    }

    /// How many Factory Tasks the machine works at once, when known.
    pub(super) fn factory_limit(&self, cx: &gpui::App) -> Option<usize> {
        self.shown_defaults(cx)
            .map(|defaults| defaults.factory_tasks_at_once)
    }

    /// Change one default where it lives. On a machine Settings shows the
    /// edit at once, the Server writes it and rereads its file, and the
    /// last reread is what Settings keeps.
    pub(super) fn change_defaults(
        &mut self,
        change: impl FnOnce(&mut ServerDefaults),
        cx: &mut Context<Self>,
    ) {
        if !self.settings_elsewhere(cx) {
            self.change_settings(
                |settings| {
                    let mut defaults = settings.server_defaults();
                    change(&mut defaults);
                    settings.set_server_defaults(defaults);
                },
                cx,
            );
            return;
        }
        let Some(mut defaults) = self.environment.defaults.clone() else {
            return;
        };
        change(&mut defaults);
        if self.send_defaults(Some(defaults.clone()), cx) {
            self.environment.defaults = Some(defaults.clone());
            if let Some(machine) = self.settings_machine(cx) {
                self.cache_machine_defaults(machine, defaults, cx);
            }
        }
        cx.notify();
    }

    /// What Settings says in place of the machine's defaults until it has
    /// said them.
    pub(super) fn defaults_unread(&self, cx: &gpui::App) -> SharedString {
        if self.settings_machine(cx).is_none() {
            return "Enable or add an environment in Connections".into();
        }
        match &self.environment.defaults_error {
            Some(DefaultsTrouble::Unread(error)) => format!("Could not read them: {error}").into(),
            _ => format!("Reading from {}…", self.machine_place(cx)).into(),
        }
    }

    /// The machine's refusal of an edit, said beside the values it kept.
    pub(super) fn defaults_unsaved(&self, cx: &gpui::App) -> Option<SharedString> {
        let Some(DefaultsTrouble::Unsaved(error)) = &self.environment.defaults_error else {
            return None;
        };
        Some(format!("Not saved on {}: {error}", self.machine_place(cx)).into())
    }

    /// The CLIs of the machine Settings is about, asked `action`.
    fn ask_clis(&mut self, action: CliAction, cx: &mut Context<Self>) -> std::io::Result<Answer<Done>> {
        let machine = self
            .settings_machine(cx)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotConnected, "No environment selected"))?;
        self.cockpit.update(cx, |cockpit, _| cockpit.cli(machine, action))
    }

    /// Ask the machine's CLIs their versions.
    pub(super) fn probe_cli_versions(&mut self, cx: &mut Context<Self>) {
        match self.ask_clis(CliAction::Versions, cx) {
            Ok(answer) => self.environment.versions = Some(answer),
            Err(error) => {
                ferrite_core::log!("could not ask the CLIs' versions: {error}");
                self.environment.cli_versions = None;
            }
        }
        cx.notify();
    }

    /// Ask every machine the window reaches whether each CLI is signed in
    /// there, but for one already being asked.
    pub(super) fn probe_sign_ins(&mut self, cx: &mut Context<Self>) {
        let machines: Vec<MachineId> = self.cockpit.read(cx).machines().collect();
        for machine in machines {
            for provider in Provider::ALL {
                if self.environment.sign_ins.of(machine, provider) == Some(SignIn::Checking) {
                    continue;
                }
                let asked = self
                    .cockpit
                    .update(cx, |cockpit, _| cockpit.sign_in(machine, provider, SignInStep::Status));
                match asked {
                    Ok(answer) => {
                        let sign_ins = &mut self.environment.sign_ins;
                        sign_ins.asked.push((machine, provider, answer));
                        sign_ins.said.insert((machine, provider), SignIn::Checking);
                    }
                    Err(error) => ferrite_core::log!("could not ask whether {provider} is signed in: {error}"),
                }
            }
        }
        cx.notify();
    }

    /// Whether every machine's CLIs are signed in, as far as the window knows.
    pub(super) fn sign_ins(&self) -> &SignIns {
        &self.environment.sign_ins
    }

    /// Whether `machine`, when it is another machine, last said
    /// `provider`'s CLI is not signed in: Settings offers its sign-in there.
    pub(super) fn cli_signed_out(&self, machine: Option<MachineId>, provider: Provider, cx: &gpui::App) -> bool {
        machine.is_some_and(|machine| {
            self.elsewhere(machine, cx) && self.environment.sign_ins.of(machine, provider) == Some(SignIn::SignedOut)
        })
    }

    /// Put up the sheet that signs `provider`'s CLI in on `machine`, with
    /// that machine's own CLI.
    pub(super) fn sign_in_cli(&mut self, machine: MachineId, provider: Provider, cx: &mut Context<Self>) {
        let model = self.cockpit.clone();
        let ask: ferrite_settings::sign_in::Ask = std::rc::Rc::new(move |step, cx| {
            model.update(cx, |cockpit, _| cockpit.sign_in(machine, provider, step.into()))
        });
        let place = self.place_of(machine, cx);
        let sheet = cx.new(|cx| SignInView::new(provider, place, ask, cx));
        cx.subscribe(&sheet, move |root, _, event: &SignInEvent, cx| match event {
            SignInEvent::SignedIn => {
                root.environment.sign_ins.said.insert((machine, provider), SignIn::SignedIn);
                cx.notify();
            }
            SignInEvent::Close => {
                root.hide_sheet(cx);
            }
        })
        .detach();
        self.show_sheet(sheets::Sheet::SignIn(sheet), cx);
    }

    /// Ask the machine to check its CLIs against the registry.
    pub(super) fn check_clis(&mut self, cx: &mut Context<Self>) {
        match self.ask_clis(CliAction::Check, cx) {
            Ok(answer) => self.environment.check = Some(answer),
            Err(error) => {
                let auto = self.prefs.settings.auto_update_clis;
                for provider in Provider::ALL {
                    let error = std::io::Error::other(error.to_string());
                    self.cli_updates.checked(provider, Err(error), auto);
                }
            }
        }
        cx.notify();
    }

    /// Have the machine install `provider`'s newest CLI.
    pub(super) fn install_cli(&mut self, provider: Provider, cx: &mut Context<Self>) {
        match self.ask_clis(CliAction::Update { provider }, cx) {
            Ok(answer) => self.environment.updates.push((provider, answer)),
            Err(error) => self.cli_updates.updated(provider, Err(error.to_string())),
        }
        cx.notify();
    }

    /// Keeps why a read or a write of the defaults failed. A failed reread
    /// behind rows already shown is only logged: the rows still stand.
    fn defaults_failed(&mut self, write: bool, error: SharedString) {
        self.environment.defaults_error = if write {
            Some(DefaultsTrouble::Unsaved(error))
        } else if self.environment.defaults.is_none() {
            Some(DefaultsTrouble::Unread(error))
        } else {
            ferrite_core::log!("could not reread the machine's defaults: {error}");
            return;
        };
    }

    /// The defaults replies that landed, in the order they were asked. A
    /// reply keeps the edits still in flight, so only the last one replaces
    /// what Settings shows; a write that failed is read back, so the rows
    /// show what the machine kept.
    fn poll_defaults(&mut self, cx: &mut Context<Self>) -> bool {
        let mut landed = Vec::new();
        let mut waiting = Vec::new();
        for ask in std::mem::take(&mut self.environment.defaults_asked) {
            if !waiting.is_empty() {
                waiting.push(ask);
                continue;
            }
            match try_answer(&ask.answer) {
                None => waiting.push(ask),
                Some(answer) => landed.push((ask.write, answer)),
            }
        }
        self.environment.defaults_asked = waiting;
        let heard = !landed.is_empty();
        let mut unsaved = false;
        for (write, answer) in landed {
            match answer {
                Ok(defaults) => {
                    if write
                        || matches!(
                            self.environment.defaults_error,
                            Some(DefaultsTrouble::Unread(_))
                        )
                    {
                        self.environment.defaults_error = None;
                    }
                    if self.environment.defaults_asked.is_empty() {
                        self.environment.defaults = Some(defaults.clone());
                        if let Some(machine) = self.settings_machine(cx) {
                            self.cache_machine_defaults(machine, defaults, cx);
                        }
                    }
                }
                Err(error) => {
                    unsaved |= write;
                    self.defaults_failed(write, self.said(&error, cx));
                }
            }
        }
        if unsaved && self.environment.defaults_asked.is_empty() {
            self.send_defaults(None, cx);
        }
        heard
    }

    pub(super) fn permission_mode_for(
        &self,
        machine: MachineId,
        provider: Provider,
        cx: &gpui::App,
    ) -> &str {
        if !self.elsewhere(machine, cx) {
            return self.prefs.settings.permission_mode_for(provider);
        }
        static DEFAULT: OnceLock<ServerDefaults> = OnceLock::new();
        self.environment.machine_defaults
            .cached
            .get(&machine)
            .unwrap_or_else(|| DEFAULT.get_or_init(ServerDefaults::default))
            .permission_mode_for(provider)
    }

    fn notify_machine_drafts(&self, machine: MachineId, cx: &mut Context<Self>) {
        let drafts: Vec<PaneIdentity> = self
            .panes
            .iter()
            .filter(|pane| {
                pane.read(cx)
                    .draft()
                    .is_some_and(|draft| draft.binding.project().machine() == machine)
            })
            .map(|pane| pane.identity)
            .collect();
        for identity in drafts {
            self.notify_part(parts::Part::Pane(identity), cx);
        }
    }

    fn cache_machine_defaults(
        &mut self,
        machine: MachineId,
        defaults: ServerDefaults,
        cx: &mut Context<Self>,
    ) {
        if !self.elsewhere(machine, cx) {
            return;
        }
        self.environment.machine_defaults.reading.remove(&machine);
        if self.environment.machine_defaults.cached.get(&machine) != Some(&defaults) {
            self.environment.machine_defaults.cached.insert(machine, defaults);
            self.notify_machine_drafts(machine, cx);
        }
    }

    fn fetch_machine_defaults(&mut self, machine: MachineId, cx: &mut gpui::App) {
        match self
            .cockpit
            .update(cx, |cockpit, _| cockpit.server_defaults(machine, None))
        {
            Ok(answer) => {
                self.environment.machine_defaults.reading.insert(machine, answer);
            }
            Err(error) => {
                ferrite_core::log!("could not read defaults for {machine:?}: {error}");
            }
        }
    }

    fn poll_machine_defaults(&mut self, cx: &mut Context<Self>) -> bool {
        let (attached_remotes, remote_targets) = {
            let cockpit = self.cockpit.read(cx);
            let mut attached = HashSet::new();
            let mut targets = Vec::new();
            for machine in cockpit.machines() {
                if cockpit.local(machine) {
                    continue;
                }
                if matches!(cockpit.server(machine), Some(ServerState::Attached { .. })) {
                    attached.insert(machine);
                    if let Some(target) = cockpit.saved_as(machine).and_then(|key| key.0.clone()) {
                        targets.push((machine, target));
                    }
                }
            }
            (attached, targets)
        };

        let mut heard = false;
        self.environment.machine_defaults
            .attached
            .retain(|machine| attached_remotes.contains(machine));
        self.environment.machine_defaults
            .reading
            .retain(|machine, _| attached_remotes.contains(machine));
        let stale_cached: Vec<MachineId> = self
            .environment
            .machine_defaults
            .cached
            .keys()
            .copied()
            .filter(|machine| !attached_remotes.contains(machine))
            .collect();
        for machine in stale_cached {
            self.environment.machine_defaults.cached.remove(&machine);
            self.notify_machine_drafts(machine, cx);
            heard = true;
        }

        let mut to_fetch = Vec::new();
        for &machine in &attached_remotes {
            if self.environment.machine_defaults.attached.insert(machine) {
                to_fetch.push(machine);
            }
        }

        let live_targets: HashSet<&str> = remote_targets
            .iter()
            .map(|(_, target)| target.as_str())
            .collect();
        self.environment.machine_defaults
            .sync_status
            .retain(|target, _| live_targets.contains(target.as_str()));
        for (machine, target) in &remote_targets {
            let status = self.setup_sync.read(cx).status(target);
            let prev = self.environment.machine_defaults.sync_status.get(target);
            if matches!(&status, Some(setup_sync::Status::InSync(_)))
                && !matches!(prev, Some(setup_sync::Status::InSync(_)))
                && !to_fetch.contains(machine)
            {
                to_fetch.push(*machine);
            }
            match status {
                Some(status) => {
                    self.environment.machine_defaults
                        .sync_status
                        .insert(target.clone(), status);
                }
                None => {
                    self.environment.machine_defaults.sync_status.remove(target);
                }
            }
        }

        for machine in to_fetch {
            self.fetch_machine_defaults(machine, cx);
        }

        let mut landed = Vec::new();
        self.environment.machine_defaults
            .reading
            .retain(|machine, answer| match try_answer(answer) {
                None => true,
                Some(reply) => {
                    landed.push((*machine, reply));
                    false
                }
            });
        for (machine, reply) in landed {
            match reply {
                Ok(defaults) => {
                    let settings_busy = self.settings_machine(cx) == Some(machine)
                        && !self.environment.defaults_asked.is_empty();
                    if settings_busy {
                        continue;
                    }
                    if self.environment.machine_defaults.cached.get(&machine) != Some(&defaults) {
                        self.environment.machine_defaults.cached.insert(machine, defaults.clone());
                        self.notify_machine_drafts(machine, cx);
                        heard = true;
                    }
                    if self.settings_machine(cx) == Some(machine)
                        && self.environment.defaults.is_some()
                        && self.environment.defaults.as_ref() != Some(&defaults)
                    {
                        self.environment.defaults = Some(defaults);
                        heard = true;
                    }
                }
                Err(error) => {
                    ferrite_core::log!("could not read defaults for {machine:?}: {error}");
                }
            }
        }

        heard
    }

    /// What the machine answered since the pump last looked.
    pub(super) fn poll_environment(&mut self, cx: &mut Context<Self>) {
        let mut heard = false;
        heard |= self.poll_defaults(cx);
        heard |= self.poll_machine_defaults(cx);
        if let Some(sheet) = self.sheets.read(cx).sign_in().cloned() {
            sheet.update(cx, |sheet, cx| sheet.poll(cx));
        }
        if let Some(sheet) = self.sheets.read(cx).endpoint().cloned() {
            sheet.update(cx, |sheet, cx| sheet.poll(cx));
        }
        let sign_ins = &mut self.environment.sign_ins;
        let mut statuses = Vec::new();
        sign_ins.asked.retain(|(machine, provider, answer)| match try_answer(answer) {
            None => true,
            Some(status) => {
                statuses.push((*machine, *provider, status));
                false
            }
        });
        for (machine, provider, status) in statuses {
            heard = true;
            let said = match status {
                Ok(Done::SignInStatus { signed_in, .. }) => match signed_in {
                    Some(true) => SignIn::SignedIn,
                    Some(false) => SignIn::SignedOut,
                    None => SignIn::Unknown,
                },
                Ok(_) => {
                    ferrite_core::log!("the machine answered a sign-in's status with something else");
                    SignIn::Unknown
                }
                Err(error) => {
                    ferrite_core::log!("could not tell whether a CLI is signed in: {error}");
                    SignIn::Unknown
                }
            };
            sign_ins.said.insert((machine, provider), said);
        }
        if let Some(answer) = take_answer(&mut self.environment.versions) {
            heard = true;
            self.environment.cli_versions = Some(match answer {
                Ok(Done::Clis { clis }) => {
                    let line = |provider| {
                        cli_line(
                            clis.iter()
                                .find(|cli| cli.provider == provider)
                                .and_then(|cli| cli.binary.as_ref()),
                        )
                    };
                    Provider::ALL.map(line)
                }
                Err(error) => {
                    let said = self.said(&error, cx);
                    Provider::ALL.map(|_| said.clone())
                }
                _ => Provider::ALL.map(|_| "unavailable".into()),
            });
        }
        if let Some(answer) = take_answer(&mut self.environment.check) {
            heard = true;
            let auto = self.prefs.settings.auto_update_clis;
            let mut reports = match answer {
                Ok(Done::Clis { clis }) => clis,
                _ => Vec::new(),
            };
            for provider in Provider::ALL {
                let status = reports
                    .iter_mut()
                    .find(|cli| cli.provider == provider)
                    .and_then(|cli| cli.status.take());
                let found = match status {
                    None => Err("the machine did not answer"),
                    Some(status) => status.known().ok_or(
                        "the machine's ferrited reported a finding this Ferrite does not know",
                    ),
                };
                self.cli_updates
                    .checked(provider, found.map_err(std::io::Error::other), auto);
            }
            self.auto_update_clis(cx);
        }
        let mut landed = Vec::new();
        self.environment
            .updates
            .retain_mut(|(provider, answer)| match answer.try_recv() {
                Err(TryRecvError::Empty) => true,
                Ok(done) => {
                    landed.push((*provider, done));
                    false
                }
                Err(error) => {
                    landed.push((*provider, Err(std::io::Error::other(error))));
                    false
                }
            });
        for (provider, answer) in landed {
            heard = true;
            match answer {
                Ok(Done::CliUpdated { binary, .. }) => {
                    // Open Threads restart on the new CLI as each goes idle,
                    // and the pickers ask for its menu now.
                    if let Some(machine) = self.settings_machine(cx) {
                        self.cockpit
                            .update(cx, |cockpit, _| cockpit.cli_replaced(machine, provider));
                    }
                    self.cli_updates.updated(provider, Ok(binary.version));
                    self.probe_cli_versions(cx);
                }
                Ok(_) => self
                    .cli_updates
                    .updated(provider, Err("the machine answered something else".into())),
                Err(error) => self.cli_updates.updated(provider, Err(error.to_string())),
            }
        }
        if heard {
            cx.notify();
        }
    }
}

/// A reply that arrived, taking its channel; a hung-up one reads as an
/// error.
fn take_answer<T>(slot: &mut Option<Answer<T>>) -> Option<std::io::Result<T>> {
    let answer = try_answer(slot.as_ref()?)?;
    *slot = None;
    Some(answer)
}

fn try_answer<T>(answer: &Answer<T>) -> Option<std::io::Result<T>> {
    match answer.try_recv() {
        Ok(answer) => Some(answer),
        Err(TryRecvError::Empty) => None,
        Err(error) => Some(Err(std::io::Error::other(error))),
    }
}

impl CockpitView {
    /// The palette's `install CLI updates` command (F-11): every provider
    /// CLI with a newer release ready installs. Nothing while one is already installing.
    pub(crate) fn install_cli_updates(&mut self, cx: &mut Context<Self>) {
        use crate::cli_updates::Badge;
        let (ready, what) = match self.cli_updates.badge() {
            Some(Badge::Ready(what)) => (true, what),
            Some(Badge::Installing(what)) => (false, what),
            None => return,
        };
        if !ready {
            ferrite_core::log!("{what}");
            return;
        }
        for provider in self.cli_updates.ready() {
            self.update_cli(provider, cx);
        }
        cx.notify();
    }

    /// One beat of the updater: ask the registry when due, then install
    /// whatever automatic updating may install now.
    pub(super) fn tick_cli_updates(&mut self, cx: &mut Context<Self>) {
        if !self.cli_updates.begin_check(std::time::Instant::now()) {
            self.auto_update_clis(cx);
            return;
        }
        self.check_clis(cx);
    }

    /// Install each ready upgrade whose provider has no Session running,
    /// when the operator lets Ferrite update on its own.
    pub(super) fn auto_update_clis(&mut self, cx: &mut Context<Self>) {
        if !self.prefs.settings.auto_update_clis {
            return;
        }
        let Some(machine) = self.settings_machine(cx) else {
            return;
        };
        for provider in self.cli_updates.ready() {
            if self.cockpit.read(cx).live_sessions(machine, provider) == 0 {
                self.update_cli(provider, cx);
            }
        }
    }

    /// Install `provider`'s newest CLI on the machine Settings is about, now.
    /// Once it lands, the model menus are asked again and every open Thread
    /// of that provider restarts on its own conversation — at once when
    /// idle, otherwise when its turn ends — so nothing keeps running the old
    /// release. Another machine's Threads are not touched.
    pub(super) fn update_cli(&mut self, provider: Provider, cx: &mut Context<Self>) {
        if self.cli_updates.begin_update(provider) {
            self.install_cli(provider, cx);
        }
    }

    /// The updater's toasts. Like the Inbox's, they wait for render, the
    /// one place with a Window in hand.
    pub(super) fn present_cli_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::cli_updates::{name, Toast};
        use gpui::component::notification::{Notification, NotificationType};
        use gpui::component::WindowExt as _;
        let toasts = self.cli_updates.take_toasts();
        let place = self.machine_place(cx);
        if toasts.is_empty() {
            // Called every render: a notify here with nothing to show would
            // rebuild the Cockpit on every frame anything else draws.
            return;
        }
        for toast in toasts {
            let notification = match toast {
                Toast::Offer { provider, latest } => {
                    let view = cx.entity().downgrade();
                    Notification::new()
                        .title(format!("{} {latest} is available on {place}", name(provider)))
                        .message("Click to update it there. Newer releases bring newer models.")
                        .with_type(NotificationType::Info)
                        .autohide(false)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| view.update_cli(provider, cx))
                                .ok();
                        })
                }
                Toast::Updated { provider, version } => Notification::new()
                    .title(format!("{} updated to {version} on {place}", name(provider)))
                    .message("Its open Threads restart on it as each finishes its turn.")
                    .with_type(NotificationType::Success)
                    .autohide(true),
                Toast::Failed { provider, detail } => Notification::new()
                    .title(format!("{} update failed on {place}", name(provider)))
                    .message(detail)
                    .with_type(NotificationType::Error)
                    .autohide(false),
            };
            window.push_notification(notification, cx);
        }
        cx.notify();
    }
}

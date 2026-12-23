//! The Settings sheet in the window (ADR 0041). The sheet is
//! `ferrite_settings::sheet::SettingsView`, made when it opens and dropped
//! once it has gone (ADR 0042). It reads what it draws through a `Source`
//! the root makes over itself (`settings_inputs`); what the operator asks
//! of the window it says as a `SettingsEvent`, which the root answers here.
//! Settings › Accounts (ADR 0055) reads the set and what every machine says
//! of it (`accounts_inputs`); what it asks goes to the whole set, on this
//! computer's Server, from which the window carries it to the rest.

use super::*;
use ferrite_client::cockpit::{Ask, ServerState};
use ferrite_core::account::{Account, AccountId};
use ferrite_core::protocol::WireAccount;
use ferrite_settings::accounts::{AccountsEvent, AccountsInputs, AccountsView, MachineFacts, SignIn};
use ferrite_settings::endpoint::{Connect, EndpointEvent, EndpointView, Finder, Kept, Purpose};
use ferrite_settings::sheet::{ProviderInputs, SettingsEvent, SettingsInputs, SettingsView};
use ferrite_settings::sign_in::{SignInEvent, SignInView, Step};
use ferrite_ui::source::Source;
use gpui::{AnyWindowHandle, App};

impl CockpitView {
    /// Everything the sheet draws from. It never reads the sheet: the
    /// sheet reads it, from its own listeners and as it draws.
    pub(super) fn settings_inputs(&self, cx: &App) -> SettingsInputs {
        let place = self.machine_place(cx);
        let machine = self.settings_machine(cx);
        let cockpit = self.cockpit.read(cx);
        let providers = Provider::ALL
            .into_iter()
            .map(|provider| ProviderInputs {
                provider,
                catalog: machine
                    .map(|machine| cockpit.model_catalog(machine, provider))
                    .unwrap_or_default(),
                announced: machine
                    .map(|machine| cockpit.announced_models(machine, provider))
                    .unwrap_or_default(),
                update: crate::cli_updates::describe(
                    provider,
                    self.cli_updates.state(provider),
                    self.prefs.settings.auto_update_clis,
                    machine.map_or(0, |machine| cockpit.live_sessions(machine, provider)),
                    &place,
                ),
                signed_out: self.cli_signed_out(machine, provider, cx),
            })
            .collect();
        SettingsInputs {
            settings: self.prefs.settings.clone(),
            providers,
            cli_versions: self.environment.cli_versions.clone(),
            scope: self.settings_scope(cx),
            dir: self.prefs.dir.clone(),
            defaults: self.shown_defaults(cx).ok_or_else(|| self.defaults_unread(cx)),
            unsaved: self.defaults_unsaved(cx),
            server: self.server_inputs(cx),
            ferrite_update: self.prefs.ferrite_updates.then(|| {
                let busy = self.in_flight_here(cx);
                self.ferrite_update.describe(busy.as_deref())
            }),
            version: version_label(env!("CARGO_PKG_VERSION"), crate::DEV).into(),
            dev: crate::DEV,
            place,
        }
    }

    /// The set as the window merges it, and what every machine it holds
    /// says of it: this computer first, then in the order Settings lists
    /// them.
    pub(super) fn accounts_inputs(&self, cx: &App) -> AccountsInputs {
        if let Some(shown) = &self.accounts_shown {
            return shown.clone();
        }
        let cockpit = self.cockpit.read(cx);
        let here = cockpit.this_computer();
        let listed = |machine| self.machines.as_ref().and_then(|machines| machines.listed_as(machine));
        let mut machines: Vec<MachineId> = cockpit.machines().collect();
        machines.sort_by_key(|machine| (Some(*machine) != here, listed(*machine)));
        let machines = machines
            .into_iter()
            .map(|machine| MachineFacts {
                key: machine,
                name: if Some(machine) == here {
                    "This computer".into()
                } else {
                    self.place_of(machine, cx)
                },
                here: Some(machine) == here,
                reachable: !matches!(cockpit.server(machine), Some(ServerState::Detached { .. })),
                held: cockpit.held_accounts(machine).to_vec(),
                accounts: cockpit
                    .accounts(machine)
                    .filter_map(|(provider, state)| {
                        let account = Account::try_from(&state.account).ok()?;
                        Some((provider, account, state.label.clone(), state.limits.clone()))
                    })
                    .collect(),
                reading: cockpit
                    .accounts(machine)
                    .filter(|(_, state)| state.reading)
                    .filter_map(|(provider, state)| Some((provider, Account::try_from(&state.account).ok()?)))
                    .collect(),
                sign_ins: Provider::ALL
                    .into_iter()
                    .filter_map(|provider| {
                        let said = self.sign_ins().of(machine, provider);
                        // The CLI calls itself signed in until it is used.
                        let expired = said != Some(SignIn::SignedOut)
                            && cockpit.accounts(machine).any(|(of, state)| {
                                of == provider && state.account == WireAccount::Cli && state.sign_in_expired
                            });
                        Some((provider, if expired { SignIn::Expired } else { said? }))
                    })
                    .collect(),
                failure: cockpit.account_sync_failure(machine).map(|failure| failure.to_string().into()),
            })
            .collect();
        AccountsInputs {
            set: cockpit.account_set(),
            machines,
            endpoints: cockpit.endpoints(),
        }
    }

    /// Carry out what Settings › Accounts asks, on the whole set.
    pub(super) fn on_accounts_event(
        &mut self,
        _: Entity<AccountsView>,
        event: &AccountsEvent,
        cx: &mut Context<Self>,
    ) {
        let asked = match event.clone() {
            AccountsEvent::Add => return self.account_sheet(None, cx),
            AccountsEvent::AddEndpoint => return self.add_endpoint_sheet(cx),
            AccountsEvent::EditEndpoint(id) => return self.edit_endpoint_sheet(id, cx),
            AccountsEvent::Refresh(id) => return self.refresh_endpoint(id, cx),
            AccountsEvent::SetHosting(id, hosting) => return self.set_hosting(id, hosting, cx),
            AccountsEvent::Renew(id, name) => return self.account_sheet(Some((id, name)), cx),
            AccountsEvent::SignIn(machine, provider) => return self.sign_in_cli(machine, provider, cx),
            AccountsEvent::Shown => {
                self.cockpit.update(cx, |cockpit, _| cockpit.refresh_usage());
                return;
            }
            AccountsEvent::Activate(provider, account) => self
                .cockpit
                .update(cx, |cockpit, _| cockpit.activate_account(provider, account)),
            AccountsEvent::Remove(id) => self.cockpit.update(cx, |cockpit, _| cockpit.remove_account(id)),
        };
        let failed = |view: &mut Self, error: std::io::Error, cx: &mut Context<Self>| {
            view.nav_notice.problem(format!("Accounts: {error}"));
            cx.notify();
        };
        match asked {
            Ok(answer) => self.when_answered(
                Ask::of(answer),
                move |view, answered, cx| {
                    if let Err(error) = answered {
                        failed(view, error, cx);
                    }
                },
                cx,
            ),
            Err(error) => failed(self, error, cx),
        }
    }

    /// Put up the sign-in sheet for a new Claude account, or a new token
    /// for `renewing`, made on this computer: its page and its code.
    pub(super) fn account_sheet(&mut self, renewing: Option<(AccountId, SharedString)>, cx: &mut Context<Self>) {
        let model = self.cockpit.clone();
        let (renew, name) = renewing.unzip();
        let ask: ferrite_settings::sign_in::Ask = std::rc::Rc::new(move |step, cx| {
            model.update(cx, |cockpit, _| match (step, &renew) {
                (Step::Start { .. }, Some(id)) => cockpit.renew_account(id.clone()),
                (Step::Start { name: Some(name) }, None) => cockpit.add_account(name),
                (Step::Finish { code: Some(code) }, _) => cockpit.finish_account(code),
                (Step::Cancel, _) => cockpit.cancel_account(),
                _ => Err(std::io::Error::other("an account is named, then takes the code its page shows")),
            })
        });
        let sheet = cx.new(|cx| SignInView::account(Provider::Claude, name, ask, cx));
        cx.subscribe(&sheet, |root, _, event: &SignInEvent, cx| {
            if *event == SignInEvent::Close {
                root.hide_sheet(cx);
            }
        })
        .detach();
        self.show_sheet(sheets::Sheet::SignIn(sheet), cx);
    }

    /// Put up the sheet that adds a self-hosted server, listing first
    /// those found on each computer that keeps servers, each beside the
    /// name the operator knows its computer by.
    fn add_endpoint_sheet(&mut self, cx: &mut Context<Self>) {
        let model = self.cockpit.clone();
        let here = self.cockpit.read(cx).this_computer();
        let machines = self
            .cockpit
            .read(cx)
            .machines()
            .map(|machine| {
                let name: SharedString = match Some(machine) == here {
                    true => std::env::var("HOSTNAME")
                        .or_else(|_| std::env::var("COMPUTERNAME"))
                        .map_or_else(|_| "this computer".into(), Into::into),
                    false => self.machine_label(machine, cx).map_or_else(|| self.place_of(machine, cx), Into::into),
                };
                (machine, name)
            })
            .collect();
        let held = self
            .accounts_inputs(cx)
            .endpoints
            .into_iter()
            .map(|shared| (shared.name, shared.home.map(|home| home.machine), shared.endpoint.address))
            .collect();
        let finder = Finder {
            find: std::rc::Rc::new(move |cx| model.update(cx, |cockpit, _| cockpit.find_endpoints())),
            machines,
            held,
        };
        self.endpoint_sheet(Purpose::Add, Some(finder), cx);
    }

    /// Put up the sheet that adds a self-hosted server on the machine it
    /// was found on, or the first that reaches it, or changes one on its
    /// home; adding, with `finder` it lists the servers found first. Once
    /// it is kept, Settings › Accounts comes back with it selected.
    pub(super) fn endpoint_sheet(&mut self, purpose: Purpose, finder: Option<Finder>, cx: &mut Context<Self>) {
        let model = self.cockpit.clone();
        let editing = match &purpose {
            Purpose::Add => None,
            Purpose::Edit(kept) => Some(ferrite_core::account::AccountId::new(kept.name.clone())),
        };
        let connect: Connect = std::rc::Rc::new(move |connection, cx| {
            model.update(cx, |cockpit, _| match &editing {
                None => cockpit.connect_endpoint(
                    connection.name,
                    connection.address,
                    connection.key,
                    connection.context,
                    Some(connection.hosting),
                    connection.on,
                ),
                Some(id) => cockpit.edit_endpoint(id.clone(), connection.address, connection.key, connection.context, connection.hosting),
            })
        });
        let sheet = cx.new(|cx| match finder {
            Some(finder) => EndpointView::finding(finder, connect, cx),
            None => EndpointView::new(purpose, connect, cx),
        });
        cx.subscribe(&sheet, |root, _, event: &EndpointEvent, cx| match event {
            EndpointEvent::Kept(id) => {
                let settings = root.show_settings(cx);
                settings.update(cx, |settings, cx| settings.show(ferrite_ui::frame::settings::PageKey::Accounts, cx));
                let accounts = settings.read(cx).accounts().clone();
                accounts.update(cx, |accounts, cx| accounts.select_endpoint(id.clone(), cx));
            }
            EndpointEvent::Close => {
                root.hide_sheet(cx);
            }
        })
        .detach();
        self.show_sheet(sheets::Sheet::Endpoint(sheet), cx);
    }

    /// Put up the sheet that changes the self-hosted server `id`, filled in
    /// as its home keeps it: only while the window reaches its home, as
    /// the page that offered Edit read it.
    fn edit_endpoint_sheet(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let shared = self.accounts_inputs(cx).endpoints.into_iter().find(|shared| shared.name.account_id() == id);
        let Some(shared) = shared else {
            return;
        };
        let Some(home) = shared.home else {
            self.nav_notice.problem(format!("Accounts: the computer {} was added on is not connected", shared.name));
            cx.notify();
            return;
        };
        let kept = Kept {
            name: shared.name.to_string(),
            address: shared.endpoint.address.to_string(),
            context: shared.endpoint.context,
            hosting: home.hosting,
            unloads: home.reported.unloads,
        };
        self.endpoint_sheet(Purpose::Edit(kept), None, cx);
    }

    /// Ask the self-hosted server `id` again what it serves, and tell
    /// Settings › Accounts how that went.
    fn refresh_endpoint(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let tell = |view: &mut Self, id: AccountId, refused: Option<SharedString>, cx: &mut Context<Self>| {
            if let Some(settings) = view.settings_sheet(cx) {
                let accounts = settings.read(cx).accounts().clone();
                accounts.update(cx, |accounts, cx| accounts.refreshed(id, refused, cx));
            }
        };
        match self.cockpit.update(cx, |cockpit, _| cockpit.refresh_endpoint(id.clone())) {
            Ok(answer) => self.when_answered(
                Ask::of(answer),
                move |view, answered, cx| {
                    let refused = answered.err().map(|error| error.to_string().into());
                    tell(view, id, refused, cx);
                },
                cx,
            ),
            Err(error) => tell(self, id, Some(error.to_string().into()), cx),
        }
    }

    /// Host the self-hosted server `id` as `hosting` on its home, all else
    /// as it is kept, and tell Settings › Accounts how that went.
    fn set_hosting(&mut self, id: AccountId, hosting: ferrite_core::endpoint::Hosting, cx: &mut Context<Self>) {
        let tell = |view: &mut Self, id: AccountId, refused: Option<SharedString>, cx: &mut Context<Self>| {
            if let Some(settings) = view.settings_sheet(cx) {
                let accounts = settings.read(cx).accounts().clone();
                accounts.update(cx, |accounts, cx| accounts.hosted(id, refused, cx));
            }
        };
        let shared = self.accounts_inputs(cx).endpoints.into_iter().find(|shared| shared.name.account_id() == id);
        let asked = match shared {
            Some(shared) => self.cockpit.update(cx, |cockpit, _| {
                let address = shared.endpoint.address.to_string();
                cockpit.edit_endpoint(id.clone(), address, None, shared.endpoint.context, hosting)
            }),
            None => Err(std::io::Error::other(format!("{} is no self-hosted server.", id.as_str()))),
        };
        match asked {
            Ok(answer) => self.when_answered(
                Ask::of(answer),
                move |view, answered, cx| {
                    let refused = answered.err().map(|error| error.to_string().into());
                    tell(view, id, refused, cx);
                },
                cx,
            ),
            Err(error) => tell(self, id, Some(error.to_string().into()), cx),
        }
    }

    pub(super) fn on_settings_event(
        &mut self,
        _: Entity<SettingsView>,
        event: &SettingsEvent,
        cx: &mut Context<Self>,
    ) {
        match event.clone() {
            SettingsEvent::Change(change) => self.change_settings(|settings| change(settings), cx),
            SettingsEvent::Defaults(change) => self.change_defaults(|defaults| change(defaults), cx),
            SettingsEvent::StepTextSize(delta) => self.step_text_size(delta, cx),
            SettingsEvent::StepFactoryLimit(delta) => self.step_factory_limit(delta, cx),
            SettingsEvent::StartAtLogin(on) => self.set_start_at_login(on, cx),
            SettingsEvent::PlaySound(sound) => self.chime(sound),
            SettingsEvent::ChooseSound(sound) => self.choose_sound_file(sound, cx),
            SettingsEvent::UpdateCli(provider) => self.update_cli(provider, cx),
            SettingsEvent::SignIn(provider) => {
                if let Some(machine) = self.settings_machine(cx) {
                    self.sign_in_cli(machine, provider, cx);
                }
            }
            SettingsEvent::CopyDiagnostics => self.copy_diagnostics(cx),
            SettingsEvent::RestartServer(window) => {
                self.in_window(window, Self::restart_this_computer, cx)
            }
            SettingsEvent::StopServer(window) => self.in_window(window, Self::stop_server, cx),
            SettingsEvent::UpdateFerrite(window) => {
                self.in_window(window, Self::press_ferrite_update, cx)
            }
        }
    }

    /// `act` with `window`, once the press that asked it has ended: a
    /// prompt it puts up needs the window.
    pub(super) fn in_window(
        &mut self,
        window: AnyWindowHandle,
        act: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let root = cx.entity();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                root.update(cx, |root, cx| act(root, window, cx));
            });
        });
    }

    pub(crate) fn settings_open(&self, cx: &App) -> bool {
        self.sheets.read(cx).settings().is_some()
    }

    /// The Settings sheet, while it is up.
    pub(crate) fn settings_sheet(&self, cx: &App) -> Option<Entity<SettingsView>> {
        self.sheets.read(cx).settings().cloned()
    }

    /// Put Settings up, on its first page, in place of any other sheet,
    /// and ask for what it shows: the CLIs' versions and the machine's
    /// defaults. Every opener comes here.
    pub(crate) fn show_settings(&mut self, cx: &mut Context<Self>) -> Entity<SettingsView> {
        let inputs = Source::of(&cx.entity(), |root: &Self, _: &(), cx| Some(root.settings_inputs(cx)));
        let connections = Source::of(&cx.entity(), |root: &Self, _: &(), cx| Some(root.connections_inputs(cx)));
        let projects = Source::of(&cx.entity(), |root: &Self, _: &(), cx| Some(root.projects_inputs(cx)));
        let accounts = Source::of(&cx.entity(), |root: &Self, _: &(), cx| Some(root.accounts_inputs(cx)));
        let view = cx.new(|cx| SettingsView::new(inputs, accounts, connections, projects, cx));
        cx.subscribe(&view, Self::on_settings_event).detach();
        let connections = view.read(cx).connections().clone();
        cx.subscribe(&connections, Self::on_connections_event).detach();
        let projects = view.read(cx).projects().clone();
        cx.subscribe(&projects, Self::on_projects_event).detach();
        let accounts = view.read(cx).accounts().clone();
        cx.subscribe(&accounts, Self::on_accounts_event).detach();
        self.show_sheet(sheets::Sheet::Settings(view.clone()), cx);
        if self.environment.cli_versions.is_none() {
            self.probe_cli_versions(cx);
        }
        self.probe_sign_ins(cx);
        self.ask_server_defaults(cx);
        view
    }
}

impl CockpitView {
    /// cmd-, and the gear: the Settings panel, toggled. Opening it probes
    /// the CLIs' versions once, off the UI thread.
    pub(super) fn open_settings(&mut self, _: &OpenSettings, _window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_settings(cx);
    }

    pub(super) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open(cx) {
            self.hide_sheet(cx);
            return;
        }
        self.show_settings(cx);
    }

    /// Settings › About's Diagnostics: what a bug report needs, on the
    /// clipboard (`ferrite_core::diagnostics::report`). The report reads
    /// up to the whole log, so it is gathered in the background.
    pub(super) fn copy_diagnostics(&mut self, cx: &mut Context<Self>) {
        let versions = self
            .environment
            .cli_versions
            .clone()
            .unwrap_or_else(|| Provider::ALL.map(|_| "unknown".into()));
        let facts: Vec<(&str, String)> = [
            (
                "Version",
                version_label(env!("CARGO_PKG_VERSION"), crate::DEV),
            ),
            (
                "Platform",
                format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            ),
        ]
        .into_iter()
        .chain(
            Provider::ALL
                .into_iter()
                .zip(versions)
                .map(|(provider, version)| (ferrite_ui::provider::cli(provider), version.to_string())),
        )
        .chain([("Open Threads", self.cockpit.read(cx).threads().len().to_string())])
        .collect();
        let dir = self.prefs.dir.clone();
        cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move { ferrite_core::diagnostics::report(&dir, &facts) })
                .await;
            this.update(cx, |view, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(report));
                if let Some(settings) = view.settings_sheet(cx) {
                    settings.update(cx, |settings, cx| settings.diagnostics_copied(cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A `settings.json` that could not be used is said once and kept on
    /// screen: the window runs on the defaults and saves nothing over the
    /// file, so a change made now lasts only until Ferrite quits.
    pub(super) fn present_unreadable_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui::component::notification::{Notification, NotificationType};
        use gpui::component::WindowExt as _;
        if self.unreadable_told {
            return;
        }
        let Some(reason) = &self.prefs.unreadable else {
            return;
        };
        self.unreadable_told = true;
        let path = self.prefs.dir.join(ferrite_core::settings::Settings::FILE);
        window.push_notification(
            Notification::new()
                .title("Settings could not be read")
                .message(format!(
                    "{}: {reason}. Ferrite is using the defaults and will not save over \
                     the file; fix or remove it, then relaunch.",
                    path.display()
                ))
                .with_type(NotificationType::Warning)
                .autohide(false),
            cx,
        );
    }

    /// Every change to the settings goes through here: saved at once
    /// (unless the file on disk could not be read, which is kept as it
    /// is), the Session defaults the spawner reads refreshed, and the facts
    /// that depend on a setting re-derived.
    pub(super) fn change_settings(
        &mut self,
        change: impl FnOnce(&mut ferrite_core::settings::Settings),
        cx: &mut Context<Self>,
    ) {
        change(&mut self.prefs.settings);
        if self.prefs.unreadable.is_none() {
            if let Err(e) = self.prefs.settings.save(&self.prefs.dir) {
                self.nav_notice.problem(format!("settings not saved: {e}"));
            }
        }
        // Saved first: a Server rereads the file.
        self.cockpit.update(cx, |cockpit, _| cockpit.settings_changed(&self.prefs.settings));
        self.machines_changed(cx);
        if let Ok(mut defaults) = self.prefs.defaults.lock() {
            *defaults = ferrite_core::settings::SessionDefaults::from_settings(&self.prefs.settings);
        }
        ferrite_pane::visual::diagram::set_enabled(
            self.prefs.settings.visuals != ferrite_core::visual::Level::Off,
            cx,
        );
        if self.facts.set_auto_title(self.prefs.settings.auto_title) {
            self.parked_changed(cx);
            for thread in self.cockpit.read(cx).threads() {
                self.facts.renamed(self.cockpit.read(cx), thread);
            }
            self.refresh_names(cx);
        }
        let reading = self.prefs.settings.reading_size;
        for review in self.panes.iter().filter_map(|pane| pane.review.review()) {
            review.update(cx, |review, cx| review.set_reading(reading, cx));
        }
        cx.notify();
    }

    /// Ask the system for a sound file, and play it from now on.
    pub(super) fn choose_sound_file(&mut self, sound: Sound, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose sound".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(file) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                view.change_settings(|s| s.set_sound_file(sound, Some(file)), cx);
            });
        })
        .detach();
    }

    /// cmd-= / cmd-- step every transcript's text size through
    /// `ReadingSize::STEPS` (12–24px), stopping at either end, and cmd-0
    /// returns it to 14: the same saved setting as Settings › Behaviour ›
    /// Text size. `delta` 0 resets.
    pub(super) fn step_text_size(&mut self, delta: i32, cx: &mut Context<Self>) {
        use ferrite_core::settings::ReadingSize;
        let now = self.prefs.settings.reading_size;
        let next = if delta == 0 {
            ReadingSize::STANDARD
        } else {
            now.step(delta)
        };
        if next != now {
            self.change_settings(|settings| settings.reading_size = next, cx);
            cx.notify();
        }
    }
}

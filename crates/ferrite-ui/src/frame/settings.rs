//! What the Settings sheet holds: pages of groups of rows, each row a
//! setting and the control that changes it. The Cockpit says which
//! settings exist and what a change does (`CockpitView::change_settings`
//! owns values and persistence); the frame lays them out and draws their
//! controls (`ferrite-frame`).

use std::rc::Rc;

use gpui::component::input::InputState;
use gpui::{App, Entity, FocusHandle, SharedString, Window};

/// The Settings pages, in sidebar order, `About` last among them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageKey {
    #[default]
    NewThreads,
    Permissions,
    Behaviour,
    Notifications,
    /// Every account Ferrite holds and each provider's CLI sign-in, the
    /// same on every linked computer (ADR 0055).
    Accounts,
    Server,
    Connections,
    /// What is still being tried, off until turned on (T3 Code's Labs).
    Labs,
    /// Every Project of every Machine, each removable with its Threads.
    Projects,
    About,
}

impl PageKey {
    pub const ALL: [PageKey; 10] = [
        PageKey::NewThreads,
        PageKey::Permissions,
        PageKey::Behaviour,
        PageKey::Notifications,
        PageKey::Accounts,
        PageKey::Server,
        PageKey::Connections,
        PageKey::Labs,
        PageKey::Projects,
        PageKey::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            PageKey::NewThreads => "New threads",
            PageKey::Permissions => "Permissions",
            PageKey::Behaviour => "Behaviour",
            PageKey::Notifications => "Notifications",
            PageKey::Accounts => "Accounts",
            PageKey::Server => "Server",
            PageKey::Connections => "Connections",
            PageKey::Labs => "Labs",
            PageKey::Projects => "Projects",
            PageKey::About => "About",
        }
    }

    /// The sidebar row's selector, `settings-page-<slug>`.
    pub fn selector(self) -> &'static str {
        match self {
            PageKey::NewThreads => "settings-page-new-threads",
            PageKey::Permissions => "settings-page-permissions",
            PageKey::Behaviour => "settings-page-behaviour",
            PageKey::Notifications => "settings-page-notifications",
            PageKey::Accounts => "settings-page-accounts",
            PageKey::Server => "settings-page-server",
            PageKey::Connections => "settings-page-connections",
            PageKey::Labs => "settings-page-labs",
            PageKey::Projects => "settings-page-projects",
            PageKey::About => "settings-page-about",
        }
    }

    /// The page `delta` rows away in sidebar order, held at either end.
    pub fn step(self, delta: isize) -> PageKey {
        let at = PageKey::ALL
            .iter()
            .position(|page| *page == self)
            .unwrap_or(0) as isize;
        let to = (at + delta).clamp(0, PageKey::ALL.len() as isize - 1);
        PageKey::ALL[to as usize]
    }
}

/// What a row's token does when pressed.
pub type Act = Rc<dyn Fn(&mut App)>;
pub type WindowAct = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct ConnectionAction {
    pub id: SharedString,
    pub label: SharedString,
    pub enabled: bool,
    pub act: WindowAct,
}

/// An environment on Settings › Connections. The Local environment has no
/// `target`: it is this computer, and its one action is its switch; a
/// remote's actions are its menu's.
#[derive(Clone)]
pub struct ConnectionRow {
    pub name: SharedString,
    pub target: SharedString,
    pub status: SharedString,
    /// Where it stands, on its mark's corner: reached, on its way, or
    /// needing the operator; nothing while it is off.
    pub mark: Option<crate::status_mark::Mark>,
    pub enabled: bool,
    pub detail: Option<SharedString>,
    pub actions: Vec<ConnectionAction>,
    pub removal: Option<(WindowAct, WindowAct)>,
    /// Its "Sync my setup" line; `None` for none.
    pub sync: Option<ConnectionSync>,
    /// Its projects folder, while it is being changed in the row.
    pub projects: Option<ProjectsFolder>,
}

/// A remote environment's setup sync (ADR 0048): its switch, and where its
/// last sync stands.
#[derive(Clone)]
pub struct ConnectionSync {
    pub on: bool,
    pub toggle: ConnectionAction,
    pub status: SharedString,
    /// The status is a failure, or a sync that stopped.
    pub failed: bool,
    /// What the operator may say to it: sync though it removes much.
    pub actions: Vec<ConnectionAction>,
}

/// A saved environment's projects folder, changed in its row: where a
/// Project copied there goes, unless the copy says otherwise.
#[derive(Clone)]
pub struct ProjectsFolder {
    pub input: Entity<InputState>,
    pub save: WindowAct,
    pub cancel: WindowAct,
}

/// A Project on Settings › Projects: where it lives, how many of its
/// Threads there are, and what its row offers. The row's title is the
/// Project's.
#[derive(Clone)]
pub struct ProjectRow {
    /// Its place in the list, which names its controls.
    pub index: usize,
    /// Its main directory.
    pub path: SharedString,
    /// `61 threads`, `1 thread`, `No threads`, or `3 running`.
    pub count: SharedString,
    /// Some of its Threads work: the count is drawn in the nav's working
    /// ink.
    pub running: bool,
    pub action: ProjectAction,
    /// Why its last removal stopped short, said under it.
    pub refusal: Option<SharedString>,
}

#[derive(Clone)]
pub enum ProjectAction {
    /// Remove, which takes no press while a Thread of it works.
    Remove { enabled: bool, ask: WindowAct },
    /// Cancel, and the button that removes it with its Threads.
    Confirm {
        label: SharedString,
        cancel: WindowAct,
        confirm: WindowAct,
    },
}

#[derive(Clone)]
pub struct ConnectionFields {
    pub remote_host: Entity<InputState>,
    pub pairing_code: Entity<InputState>,
    pub host: Entity<InputState>,
    pub username: Entity<InputState>,
    pub port: Entity<InputState>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConnectionMode {
    #[default]
    Remote,
    Ssh,
}

#[derive(Clone)]
pub struct ConnectionSuggestion {
    pub value: SharedString,
    pub label: SharedString,
    pub address: SharedString,
}

#[derive(Clone)]
pub struct ConnectionSuggestions {
    pub rows: Vec<ConnectionSuggestion>,
    pub highlighted: Option<usize>,
    pub message: Option<SharedString>,
    pub scroll: gpui::ScrollHandle,
}

#[derive(Clone)]
pub struct ConnectionVerification {
    pub target: SharedString,
    pub prompt: SharedString,
    pub response: Option<Entity<InputState>>,
    pub focus: Option<FocusHandle>,
    pub expires: SharedString,
    pub submit: WindowAct,
}

#[derive(Clone)]
pub enum ConnectionForm {
    Closed {
        open: WindowAct,
        error: Option<SharedString>,
    },
    Editing {
        fields: ConnectionFields,
        mode: ConnectionMode,
        /// The saved link this form signs back in to, by name: its session
        /// ended there and a new pairing code renews it.
        signing_in: Option<SharedString>,
        focus: FocusHandle,
        suggestions: Option<ConnectionSuggestions>,
        choose_mode: Rc<dyn Fn(ConnectionMode, &mut Window, &mut App)>,
        open_suggestions: WindowAct,
        choose_host: Rc<dyn Fn(SharedString, &mut Window, &mut App)>,
        progress: Option<SharedString>,
        error: Option<SharedString>,
        warning: Option<SharedString>,
        verification: Option<ConnectionVerification>,
        submit: WindowAct,
        cancel: WindowAct,
    },
}

/// A row's control, as the frame draws it.
#[derive(Clone)]
pub enum Control {
    ConnectionForm(ConnectionForm),
    ConnectionRow(ConnectionRow),
    Project(ProjectRow),
    /// Two options, a token each, the chosen one inverse.
    Tokens {
        id: &'static str,
        options: Vec<(SharedString, bool)>,
        pick: Rc<dyn Fn(usize, &mut App)>,
    },
    /// More options: the chosen one's label and a chevron that opens them.
    Chooser {
        id: &'static str,
        selected: SharedString,
        options: Vec<(SharedString, bool)>,
        pick: Rc<dyn Fn(usize, &mut App)>,
    },
    /// On or off, as one word.
    Toggle {
        id: &'static str,
        checked: bool,
        change: Rc<dyn Fn(bool, &mut App)>,
    },
    /// `‹ 14px ›`.
    Stepper {
        id: &'static str,
        value: SharedString,
        can_down: bool,
        can_up: bool,
        step: Rc<dyn Fn(i32, &mut App)>,
    },
    /// A chosen file's name, then a token per act.
    FileChoice {
        id: &'static str,
        value: SharedString,
        acts: Vec<(&'static str, Act)>,
    },
    /// A read-only value.
    Fact {
        value: SharedString,
    },
    /// The one button that does something about the row, or its value as a
    /// fact reads when there is nothing to do. Its act has the window it was
    /// pressed in, never reaching for it by a handle.
    Action {
        id: &'static str,
        value: SharedString,
        button: Option<SharedString>,
        act: Rc<dyn Fn(&mut Window, &mut App)>,
    },
    /// A path shown from `~`, with the copy button that copies it whole.
    PathFact { path: String, shown: SharedString },
}

/// One setting: its label, an optional one-line hint, and its control.
#[derive(Clone)]
pub struct Row {
    pub title: SharedString,
    pub hint: SharedString,
    /// The chord the hint opens with, as `components::bound_chord` spells
    /// this platform's key table (`cmd-B`, `ctrl-B`): drawn as keys.
    pub keys: Option<SharedString>,
    pub control: Control,
    /// A dependent setting, drawn indented under the row before it.
    pub nested: bool,
}

impl Row {
    pub fn new(title: impl Into<SharedString>, hint: impl Into<SharedString>, control: Control) -> Self {
        Self {
            title: title.into(),
            hint: hint.into(),
            keys: None,
            control,
            nested: false,
        }
    }

    /// Open the hint with the chord the key table binds `action` to, read
    /// as the platform spells it. An unbound action leaves the row without
    /// a hint: its words name a key that would not act.
    pub fn bound_keys(mut self, action: &str) -> Self {
        match crate::components::bound_chord(action) {
            Some(keys) => self.keys = Some(keys.into()),
            None => self.hint = SharedString::default(),
        }
        self
    }

    /// Stand under the row before it: a setting that depends on it.
    pub fn nested(mut self) -> Self {
        self.nested = true;
        self
    }

    /// Whether the row's value gives way when the two sides do not fit on
    /// one line: a fact's, or an action's with nothing to do, wraps or is
    /// cut beside a label that holds its width. Every other row's label
    /// and line wrap, and its control holds its width.
    pub fn value_gives_way(&self) -> bool {
        matches!(
            self.control,
            Control::Fact { .. } | Control::PathFact { .. } | Control::Action { button: None, .. }
        )
    }
}

/// A group of rows under a quiet label; a provider group's label leads
/// with its logomark in brand colour.
#[derive(Clone)]
pub struct Group {
    pub title: Option<&'static str>,
    pub mark: Option<(&'static str, u32)>,
    /// The machine the group alone applies to, said under its label
    /// (`Applies to box`).
    pub scope: Option<SharedString>,
    pub rows: Vec<Row>,
    /// What the group says under its rows when the list it holds is empty.
    pub note: Option<SharedString>,
}

impl Group {
    pub fn new(title: Option<&'static str>) -> Self {
        Self {
            title,
            mark: None,
            scope: None,
            rows: Vec::new(),
            note: None,
        }
    }

    /// Say under the label which machine the group alone applies to.
    pub fn scope(mut self, scope: impl Into<SharedString>) -> Self {
        self.scope = Some(scope.into());
        self
    }

    /// The sentence an empty list says (`No machines yet`).
    pub fn note(mut self, note: impl Into<SharedString>) -> Self {
        self.note = Some(note.into());
        self
    }

    pub fn mark(mut self, path: &'static str, ink: u32) -> Self {
        self.mark = Some((path, ink));
        self
    }

    pub fn rows(mut self, rows: impl IntoIterator<Item = Row>) -> Self {
        self.rows.extend(rows);
        self
    }
}

pub struct Page {
    pub key: PageKey,
    pub body: Body,
    /// The other machine the page's settings apply to, said atop it in
    /// `TEXT_3` (`Applying settings on box`); about this computer, nothing.
    /// A group that alone applies to a machine says so under its label
    /// (`Group::scope`).
    pub scope: Option<SharedString>,
}

/// What a page holds: groups of setting cards under its heading, or
/// Accounts' list beside the account it selects, which fills the page.
pub enum Body {
    Groups(Vec<Group>),
    Accounts(AccountsPage),
}

pub fn page(key: PageKey, groups: Vec<Group>) -> Page {
    Page {
        key,
        body: Body::Groups(groups),
        scope: None,
    }
}

impl Page {
    pub fn scope(mut self, scope: Option<SharedString>) -> Self {
        self.scope = scope;
        self
    }

    /// Its groups; none on a page of its own shape.
    pub fn groups(&self) -> &[Group] {
        match &self.body {
            Body::Groups(groups) => groups,
            Body::Accounts(_) => &[],
        }
    }
}

/// Settings › Accounts (ADR 0055): each provider's accounts, then the
/// servers the operator hosts (ADR 0056), beside the one selected.
#[derive(Clone)]
pub struct AccountsPage {
    pub groups: Vec<AccountGroup>,
    pub detail: Option<AccountDetail>,
}

/// One group of the list, under its mark, its name and its `+`: a
/// provider's accounts, or the self-hosted servers.
#[derive(Clone)]
pub struct AccountGroup {
    pub origin: crate::provider::Origin,
    pub add: WindowAct,
    pub rows: Vec<AccountRow>,
}

/// A row of the list: its name, what it says at its end, and its press.
#[derive(Clone)]
pub struct AccountRow {
    pub name: SharedString,
    pub end: RowEnd,
    pub selected: bool,
    pub select: WindowAct,
}

/// What a row says at its end.
#[derive(Clone)]
pub enum RowEnd {
    /// An account: its weekly use once that runs tight (`93%`, from
    /// `USAGE_TIGHT`), and a tick while it is its provider's active one.
    Account { active: bool, tight: Option<SharedString> },
    /// A server: how many models it serves, working while it is asked
    /// again.
    Models { count: SharedString, refreshing: bool },
}

/// The one selected: its mark, its name and its `⋯`, what it is, and where
/// each Machine stands with it.
#[derive(Clone)]
pub struct AccountDetail {
    pub origin: crate::provider::Origin,
    pub name: SharedString,
    pub menu: AccountMenu,
    pub body: DetailBody,
    pub machines: Vec<AccountMachine>,
}

/// What the detail says between its head and its Machines.
#[derive(Clone)]
pub enum DetailBody {
    /// An account: its plan and its Make active (`None` while it is the
    /// active one) in the head, then its usage: `Read 2m ago`, or `Not
    /// reported` with no reading, and its 5-hour and Weekly windows; none
    /// of it where its Machine's line says why there is none.
    Account {
        plan: Option<SharedString>,
        make_active: Option<WindowAct>,
        read: Option<SharedString>,
        windows: Vec<UsageWindow>,
    },
    /// A self-hosted server: its facts, each with a value, top to bottom,
    /// its "Free the GPU when idle" switch where its home can, and when it
    /// is rested; then each model it serves as it names it, working while
    /// it is asked again, then why that failed.
    Endpoint {
        facts: Vec<Fact>,
        frees: Option<Frees>,
        /// `Frees the GPU in 6 min`, `GPU freed`, `Stops in 6 min`.
        rest: Option<SharedString>,
        models: Vec<SharedString>,
        refreshing: bool,
        refused: Option<SharedString>,
    },
}

/// A server's "Free the GPU when idle" switch: whether it is on, after how
/// long (`after 10 min`), and what flips it.
#[derive(Clone)]
pub struct Frees {
    pub on: bool,
    pub after: SharedString,
    pub toggle: ConnectionAction,
}

/// One of a server's facts: `Address`, `http://100.64.0.7:8080`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fact {
    pub title: &'static str,
    pub value: SharedString,
    /// A command its home runs: in the code face, cut short, whole under
    /// the pointer.
    pub command: bool,
}

#[derive(Clone)]
pub enum AccountMenu {
    /// A CLI sign-in: nothing to renew or remove.
    None,
    /// Its `⋯`: an account's Renew and Remove, a server's Refresh models
    /// and Remove.
    Actions(Vec<ConnectionAction>),
    /// Remove pressed: Cancel, and the button that removes it.
    Confirm { cancel: WindowAct, confirm: WindowAct },
}

/// One usage window: its name, the share used, its meter, where even
/// spending would stand on it and when it resets.
#[derive(Clone)]
pub struct UsageWindow {
    pub name: SharedString,
    pub used: f32,
    pub pace: Option<f32>,
    /// `93%`.
    pub percent: SharedString,
    pub tight: bool,
    /// `Resets Thu 2:00 pm`, when the reading says.
    pub resets: Option<SharedString>,
}

/// A Machine's line in the detail: its mark, its name, where the account
/// stands there, with why under the pointer when it is known, and a
/// sign-in where its CLI is signed out.
#[derive(Clone)]
pub struct AccountMachine {
    pub name: SharedString,
    pub tone: Tone,
    pub status: SharedString,
    pub why: Option<SharedString>,
    pub sign_in: Option<WindowAct>,
}

/// How a status reads: well, needing attention soon, failing, or not known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Good,
    Warn,
    Bad,
    Quiet,
}

/// `options`' labels and chosen flags, and a pick by index that changes
/// the setting to that option's value.
fn erase<T: Clone + 'static>(
    options: Vec<(SharedString, bool, T)>,
    change: impl Fn(T, &mut App) + 'static,
) -> (Vec<(SharedString, bool)>, Rc<dyn Fn(usize, &mut App)>) {
    let shown = options
        .iter()
        .map(|(label, selected, _)| (label.clone(), *selected))
        .collect();
    let values: Vec<T> = options.into_iter().map(|(_, _, value)| value).collect();
    let pick = Rc::new(move |at: usize, cx: &mut App| change(values[at].clone(), cx));
    (shown, pick)
}

/// Two or three options are a segmented control, the chosen segment lit;
/// more are a chooser (the value and a chevron that opens a menu).
pub fn choices<T: Clone + 'static>(
    id: &'static str,
    title: &'static str,
    detail: impl Into<SharedString>,
    options: Vec<(SharedString, bool, T)>,
    change: impl Fn(T, &mut App) + 'static,
) -> Row {
    // Long ladders are values to choose, not a second row of navigation.
    if options.len() > 3 {
        return chooser(id, title, detail, options, change);
    }
    let (options, pick) = erase(options, change);
    Row::new(title, detail, Control::Tokens { id, options, pick })
}

/// A choice from a list: the current value and a chevron; the menu keeps
/// every value, the standing one checked.
pub fn chooser<T: Clone + 'static>(
    id: &'static str,
    title: &'static str,
    detail: impl Into<SharedString>,
    options: Vec<(SharedString, bool, T)>,
    change: impl Fn(T, &mut App) + 'static,
) -> Row {
    let selected = options
        .iter()
        .find(|(_, selected, _)| *selected)
        .map(|(label, _, _)| label.clone())
        .unwrap_or_else(|| "Choose".into());
    let (options, pick) = erase(options, change);
    Row::new(
        title,
        detail,
        Control::Chooser {
            id,
            selected,
            options,
            pick,
        },
    )
}

/// The unset value of every setting a CLI decides for itself.
pub const CLI_DEFAULT: &str = "CLI default";

/// Keep the effective selected value represented even when it is an alias or
/// absent from the current catalog. No choice is silently made for the user.
pub fn model_options(
    catalog: Vec<ferrite_core::ModelInfo>,
    chosen: Option<&str>,
) -> Vec<(SharedString, bool, Option<String>)> {
    let chosen = chosen.filter(|value| *value != "default");
    let mut represented = chosen.is_none();
    let mut options = vec![(CLI_DEFAULT.into(), represented, None)];
    for model in catalog.into_iter().filter(|model| model.value != "default") {
        let selected = !represented && chosen.is_some_and(|chosen| model.is(chosen));
        represented |= selected;
        options.push((crate::provider::listed_name(&model).into(), selected, Some(model.value)));
    }
    if !represented {
        let chosen = chosen.expect("the default always has a row");
        options.push((chosen.to_string().into(), true, Some(chosen.to_string())));
    }
    options
}

/// An on/off setting: one word that flips it.
pub fn toggle(
    id: &'static str,
    title: &'static str,
    detail: impl Into<SharedString>,
    checked: bool,
    change: impl Fn(bool, &mut App) + 'static,
) -> Row {
    Row::new(
        title,
        detail,
        Control::Toggle {
            id,
            checked,
            change: Rc::new(change),
        },
    )
}

/// A size stepper: `‹ 14px ›`. An end with nowhere to go takes no press.
pub fn stepper(
    id: &'static str,
    title: &'static str,
    detail: impl Into<SharedString>,
    value: SharedString,
    can_down: bool,
    can_up: bool,
    step: impl Fn(i32, &mut App) + 'static,
) -> Row {
    Row::new(
        title,
        detail,
        Control::Stepper {
            id,
            value,
            can_down,
            can_up,
            step: Rc::new(step),
        },
    )
}

/// A file the operator may choose in place of a built-in (a sound): its
/// name, or `built_in`'s words, then a token per `acts` (`Play`,
/// `Choose…`, `Use built-in`).
pub fn file_choice(
    id: &'static str,
    title: &'static str,
    detail: impl Into<SharedString>,
    file: Option<&std::path::Path>,
    built_in: &'static str,
    acts: Vec<(&'static str, Act)>,
) -> Row {
    let value: SharedString = file
        .and_then(|file| file.file_name())
        .map(|name| name.to_string_lossy().into_owned().into())
        .unwrap_or_else(|| built_in.into());
    Row::new(title, detail, Control::FileChoice { id, value, acts })
}

/// A read-only fact (About): its key at the left, its value at the right.
pub fn fact(title: &'static str, value: SharedString) -> Row {
    Row::new(title, "", Control::Fact { value })
}

/// A row that says where something stands (its hint) and, when there is
/// something to do about it, offers the one button that does it. With
/// nothing to do, the row reads its `value` as a fact does.
pub fn action(
    id: &'static str,
    title: &'static str,
    detail: impl Into<SharedString>,
    value: SharedString,
    button: Option<SharedString>,
    act: impl Fn(&mut Window, &mut App) + 'static,
) -> Row {
    Row::new(
        title,
        detail,
        Control::Action {
            id,
            value,
            button,
            act: Rc::new(act),
        },
    )
}

/// A path fact: shown from `~` when it lies under the home directory, and
/// copied whole on a click; `copied` once it has been.
pub fn path_fact(title: &'static str, path: String) -> Row {
    let shown: SharedString = home_relative(&path, std::env::var("HOME").ok().as_deref()).into();
    Row::new(title, "", Control::PathFact { path, shown })
}

/// `path` from `~` when it lies under `home`.
fn home_relative(path: &str, home: Option<&str>) -> String {
    match home.filter(|home| home.len() > 1) {
        Some(home) => match path.strip_prefix(home.trim_end_matches('/')) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
            _ => path.to_string(),
        },
        None => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_choices_keep_default_alias_and_custom_values_selected() {
        use ferrite_core::{models::fallback, provider::Provider};
        for provider in Provider::ALL {
            let options = model_options(fallback(provider), None);
            assert_eq!(options.iter().filter(|(_, on, _)| *on).count(), 1);
            assert_eq!(options[0], ("CLI default".into(), true, None));
        }
        let options = model_options(fallback(Provider::Claude), Some("claude-sonnet-5-5"));
        let selected: Vec<_> = options.iter().filter(|(_, on, _)| *on).collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].2.as_deref(), Some("sonnet"));
        let options = model_options(fallback(Provider::Codex), Some("private-model"));
        assert_eq!(
            options.last().unwrap(),
            &("private-model".into(), true, Some("private-model".into()))
        );
        assert_eq!(options.iter().filter(|(_, on, _)| *on).count(), 1);
    }

    /// A served model in Claude's chooser names its server, chosen or not.
    #[test]
    fn a_served_model_is_offered_with_its_server() {
        let gpu = ferrite_core::endpoint::EndpointName::parse("gpu").unwrap();
        let catalog = ferrite_core::endpoint::rows(&gpu, &["qwen3-coder-30b".into()]);
        let options = model_options(catalog, Some("@gpu/qwen3-coder-30b"));
        assert_eq!(
            options.last().unwrap(),
            &("qwen3-coder-30b \u{b7} gpu".into(), true, Some("@gpu/qwen3-coder-30b".into()))
        );
    }

    #[test]
    fn pages_step_in_sidebar_order_and_hold_at_the_ends() {
        assert_eq!(PageKey::NewThreads.step(1), PageKey::Permissions);
        assert_eq!(PageKey::Behaviour.step(1), PageKey::Notifications);
        assert_eq!(PageKey::Notifications.step(1), PageKey::Accounts);
        assert_eq!(PageKey::Accounts.step(1), PageKey::Server);
        assert_eq!(PageKey::About.step(1), PageKey::About);
        assert_eq!(PageKey::NewThreads.step(-1), PageKey::NewThreads);
        assert_eq!(PageKey::Server.step(1), PageKey::Connections);
        assert_eq!(PageKey::Connections.step(1), PageKey::Labs);
        assert_eq!(PageKey::Labs.step(1), PageKey::Projects);
        assert_eq!(PageKey::Projects.step(1), PageKey::About);
        assert_eq!(PageKey::About.step(-9), PageKey::NewThreads);
        assert_eq!(PageKey::default(), PageKey::NewThreads);
    }

    #[test]
    fn a_path_under_home_reads_from_tilde() {
        let home = Some("/Users/op");
        assert_eq!(
            home_relative("/Users/op/Library/ferrite/threads", home),
            "~/Library/ferrite/threads"
        );
        assert_eq!(home_relative("/Users/op", home), "~");
        assert_eq!(
            home_relative("/Users/operator/x", home),
            "/Users/operator/x"
        );
        assert_eq!(home_relative("/tmp/x", home), "/tmp/x");
        assert_eq!(home_relative("/tmp/x", None), "/tmp/x");
        assert_eq!(home_relative("/x", Some("/")), "/x");
    }
}

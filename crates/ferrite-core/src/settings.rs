//! Operator preferences: one JSON file under the store directory, durable
//! across launches.
//!
//! Settings are a menu of defaults, never history: the Thread headers keep
//! each Thread's own provider and model as the durable truth, so a settings
//! file lost or damaged by hand changes what the *next* Thread starts with
//! and nothing that already exists. `load` never writes, and says why a
//! file it could not use was refused: a bad file is worth more to the
//! operator whole than replaced by defaults they did not choose, and the
//! window tells them so rather than silently running on the defaults.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::prompt_queue::FollowUp;
use crate::provider::Provider;
use crate::sound::Sound;
use crate::{MachineKey, SavedThread, ThreadId};

/// The operator's preferences. Every field has a default, and the file is
/// read with `#[serde(default)]`: a field missing from the file takes its
/// default, and a field this build does not know is ignored, so a settings
/// file written by a newer Ferrite still loads here (forward compatible).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The Provider a new Thread starts on. Default: Claude.
    pub default_provider: Provider,
    /// The Claude model to ask for. `None` is the CLI's own default;
    /// otherwise a value the CLI accepts ("sonnet", "claude-fable-5-1").
    pub claude_model: Option<String>,
    /// The Codex model to ask for. `None` is the codex config default.
    pub codex_model: Option<String>,
    pub grok_model: Option<String>,
    pub gemini_model: Option<String>,
    /// The reasoning effort a new Claude Thread starts with (`"low"` …
    /// `"max"`). `None` is the CLI's own default.
    pub claude_effort: Option<String>,
    /// The reasoning effort a new Codex Thread starts with (`"low"` …
    /// `"ultra"` where the model takes it). `None` is the codex config
    /// default.
    pub codex_effort: Option<String>,
    pub grok_effort: Option<String>,
    pub gemini_effort: Option<String>,
    /// Claude's permission mode. `None` is the CLI default; otherwise
    /// "default" | "acceptEdits" | "plan" | "bypassPermissions".
    pub claude_permission_mode: Option<String>,
    pub grok_permission_mode: Option<String>,
    /// agy's mode: "default" | "accept-edits" | "auto" | "plan" |
    /// "dangerously-skip-permissions".
    pub gemini_permission_mode: Option<String>,
    /// Codex's approval policy: "on-request" (default) | "untrusted" | "never".
    pub codex_approval_policy: String,
    /// Codex's sandbox. `None` is the codex default; otherwise
    /// "read-only" | "workspace-write" | "danger-full-access".
    pub codex_sandbox: Option<String>,
    /// Whether the navigation rail is collapsed. Default: false.
    pub nav_collapsed: bool,
    /// Preferred sidebar width. None uses the 256px default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nav_width_px: Option<f32>,
    /// Whether the Solo view's right panel (Changes, PR, Context) shows
    /// where the window has room for it; ⌥⌘B and its own hide button
    /// flip it. Default: false, as Claude opens with the transcript alone;
    /// a saved choice is kept.
    pub panel_shown: bool,
    pub context_card_preferences: ContextCardPreferences,
    /// The Threads pinned to the top of the nav's list, each with its
    /// machine, in the order they were pinned (the row menu's `Pin`). A
    /// pin whose Thread is gone is passed over. Default: none.
    #[serde(deserialize_with = "saved_pins")]
    pub pinned_threads: Vec<SavedThread>,
    /// The nav's shelves the operator opened (ADR 0040). Default: none, as
    /// every shelf starts folded.
    pub open_shelves: Vec<NavShelf>,
    /// Whether deleting a Thread asks first. Default: true.
    pub confirm_delete: bool,
    /// Whether an untitled Thread is named from its first prompt: by this
    /// machine's titler, and in this window's lists before a title lands.
    /// Default: true.
    pub auto_title: bool,
    /// What Enter does with a message while a turn runs; ⌘Enter does the
    /// other. Default: steer.
    pub follow_up: FollowUp,
    /// Whether Ferrite predicts a follow-up prompt in the empty Composer.
    /// Default: true.
    pub placeholder_suggestions: bool,
    /// The transcript's text size, in every Pane: the answer prose in px,
    /// one of `ReadingSize::STEPS`; every other transcript measure scales
    /// from it. Default: 13, the look's body size (an explicitly saved size
    /// is kept as it was).
    pub reading_size: ReadingSize,
    /// Whether a newer provider CLI is installed without asking, once no
    /// Session of that provider is running — new models arrive only
    /// through a newer CLI. Off, Ferrite still offers each update.
    /// Default: true.
    pub auto_update_clis: bool,
    /// Whether Ferrite looks for a newer release of itself every few
    /// hours and downloads it. Installing still waits for a restart, which
    /// Ferrite offers and never forces. Off, Settings checks on request.
    /// Default: true.
    pub check_for_updates: bool,
    /// Whether the Server starts at login (ADR 0025): a LaunchAgent on
    /// macOS, the Run key on Windows. Default: true.
    pub start_at_login: bool,
    /// Whether the Server keeps its computer awake while an agent works
    /// there. Default: true.
    pub keep_awake: bool,
    /// Whether agents may show interactive visuals inline (Ferrite's own
    /// `show_visual` tool), and how readily: Off (not offered), When asked,
    /// or Automatic. Applies to Sessions started after it changes; a Codex
    /// thread keeps the tool it started with. Off also leaves ```mermaid
    /// fences as code rather than diagrams. Default: When asked.
    pub visuals: crate::visual::Level,
    /// The operator's own palette commands, in the order the palette
    /// lists them (`user_commands`). Default: none.
    pub commands: Vec<crate::user_commands::UserCommand>,
    /// The operator's keys over the defaults: an action's name to the
    /// keystroke that runs it instead (`"palette::Toggle": "cmd-p"`), or
    /// `null` to unbind it. Read at launch; the palette's `reset keys`
    /// clears it. Default: none.
    pub keys: BTreeMap<String, Option<String>>,
    /// Whether a Thread that finished or needs you plays a sound (ADR
    /// 0017). Default: true.
    pub sounds: bool,
    /// The file played when a Thread finishes, instead of the built-in
    /// chime. `None` is the built-in one.
    pub done_sound: Option<PathBuf>,
    /// The file played when a Thread needs you, instead of the built-in
    /// chime. `None` is the built-in one.
    pub needs_you_sound: Option<PathBuf>,
    /// Whether Claude's Threads play their sounds. Default: true.
    pub claude_sounds: bool,
    /// Whether Codex's Threads play their sounds. Default: true.
    pub codex_sounds: bool,
    pub grok_sounds: bool,
    pub gemini_sounds: bool,
    /// Whether a Thread that finished or needs you posts a system
    /// notification while Ferrite's window is in the background.
    /// Default: true.
    pub system_notifications: bool,
    /// The use, in percent, at which a provider's 5-hour or weekly window
    /// warns: one toast as a window rises past each. Empty turns the
    /// warnings off. Default: 80 and 95.
    pub allowance_warnings: Vec<u8>,
    /// Other computers whose Servers the window can be on, over ssh (ADR
    /// 0026), in the nav's order. Default: none.
    pub machines: Vec<crate::machine::Machine>,
    /// Whether this client can use this computer. Running agents are unaffected.
    pub local_environment_enabled: bool,
    /// The self-hosted forges a review reads pull requests from, besides
    /// github.com, gitlab.com and Azure DevOps (reviewr's `*_host` keys,
    /// ADR 0021). Default: none.
    pub forge_hosts: ForgeHosts,
    /// How many Factory Tasks work at once; the rest wait in Queued
    /// (ADR 0037, #225). Default: 3.
    pub factory_tasks_at_once: usize,
    /// The models the model picker's star marked, in the order they were
    /// starred: its Favourites tab, and the first rows of their provider's
    /// own tab. Default: none.
    pub favourite_models: Vec<FavouriteModel>,
    /// What is still being tried out (Settings › Labs). Default: all off.
    pub labs: Labs,
}

/// What is still being tried out, each off until the operator turns it on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Labs {
    /// Whether a Thread may start a Delegate on another machine, and this
    /// machine's Server takes one. Default: off.
    pub linked_machines: bool,
}

/// The defaults a Server owns: what the machine whose Server runs the
/// Sessions starts them with, kept in that machine's own `settings.json`.
/// A window on another machine reads and writes them through the Server
/// (`Op::ServerDefaults`), never through its own file. Every other
/// setting is the window's: how it looks and what it starts new Threads
/// with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerDefaults {
    pub claude_permission_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grok_permission_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_permission_mode: Option<String>,
    pub codex_approval_policy: String,
    pub codex_sandbox: Option<String>,
    pub placeholder_suggestions: bool,
    /// Whether the machine's titler names a Thread from its first prompt
    /// (`auto_title`). Written only when off, so a defaults message from
    /// before it says what it said.
    #[serde(skip_serializing_if = "is_on")]
    pub auto_title: bool,
    /// Whether the machine stays awake while an agent works there
    /// (`keep_awake`), written only when off as `auto_title` is.
    #[serde(skip_serializing_if = "is_on")]
    pub keep_awake: bool,
    pub factory_tasks_at_once: usize,
    /// Settings › Labs › Linked machines (`Labs::linked_machines`): the
    /// machine's own, as T3 Code scopes Linked environments to its server.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub linked_machines: bool,
}

impl Default for ServerDefaults {
    fn default() -> Self {
        Settings::default().server_defaults()
    }
}

impl ServerDefaults {
    pub fn permission_mode_for(&self, provider: Provider) -> &str {
        resolve_permission_mode(
            provider,
            self.claude_permission_mode.as_deref(),
            &self.codex_approval_policy,
            self.grok_permission_mode.as_deref(),
            self.gemini_permission_mode.as_deref(),
        )
    }
}

fn resolve_permission_mode<'a>(
    provider: Provider,
    claude: Option<&'a str>,
    codex: &'a str,
    grok: Option<&'a str>,
    gemini: Option<&'a str>,
) -> &'a str {
    match provider {
        Provider::Claude => claude.unwrap_or("default"),
        Provider::Codex => codex,
        Provider::Grok => grok.unwrap_or("default"),
        Provider::Gemini => gemini.unwrap_or("default"),
    }
}

fn is_on(on: &bool) -> bool {
    *on
}

/// One starred model: its provider and the value the provider takes for it
/// (`opus`, `gpt-5.6`), `default` for the provider's own default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavouriteModel {
    pub provider: Provider,
    pub model: String,
}

/// One self-hosted host per forge, each a bare hostname (`ghe.corp.example`)
/// no built-in forge already claims.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ForgeHosts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gitlab: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub azure_devops: Option<String>,
}

impl ForgeHosts {
    /// What a review's pull request read resolves remotes against. Hosts
    /// reviewr refuses are all dropped, as it refuses a config naming one,
    /// and the log says why.
    pub fn review_config(&self) -> ferrite_reviewr::config::PluginConfig {
        ferrite_reviewr::config::PluginConfig::with_hosts(
            self.github.as_deref(),
            self.gitlab.as_deref(),
            self.azure_devops.as_deref(),
        )
        .unwrap_or_else(|error| {
            crate::log!("settings: forge_hosts refused: {error}");
            ferrite_reviewr::config::PluginConfig::default()
        })
    }
}

/// The transcript's text size in px, independent of provider and Thread:
/// a browser-style zoom over `STEPS`, 13 the standard (the look's body size).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReadingSize(u8);

impl ReadingSize {
    /// The sizes cmd-= and cmd-- step through: one pixel at a time where a
    /// pixel is a visible step, two above 16.
    pub const STEPS: [u8; 9] = [12, 13, 14, 15, 16, 18, 20, 22, 24];
    pub const STANDARD: ReadingSize = ReadingSize(13);
    pub const SMALLEST: ReadingSize = ReadingSize(Self::STEPS[0]);
    pub const LARGEST: ReadingSize = ReadingSize(Self::STEPS[Self::STEPS.len() - 1]);

    /// The step nearest `px` (a hand-edited file may say anything).
    pub fn nearest(px: u8) -> ReadingSize {
        let step = Self::STEPS
            .iter()
            .copied()
            .min_by_key(|step| (i16::from(*step) - i16::from(px)).abs())
            .unwrap_or(Self::STANDARD.0);
        ReadingSize(step)
    }

    pub fn px(self) -> u8 {
        self.0
    }

    /// `delta` steps larger (positive) or smaller, stopping at either end.
    pub fn step(self, delta: i32) -> ReadingSize {
        let at = Self::STEPS
            .iter()
            .position(|step| *step == self.0)
            .unwrap_or(1) as i32;
        let to = (at + delta).clamp(0, Self::STEPS.len() as i32 - 1) as usize;
        ReadingSize(Self::STEPS[to])
    }
}

impl Default for ReadingSize {
    fn default() -> Self {
        Self::STANDARD
    }
}

/// A shelf at the foot of the nav's list (ADR 0040), in drawing order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NavShelf {
    Working,
    Snoozed,
    Parked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextCardItem {
    Environment,
    Branch,
    Changes,
    Lineage,
    Context,
    Load,
}

impl ContextCardItem {
    /// The details card's groups, in its order.
    pub const ALL: [Self; 6] = [
        Self::Environment,
        Self::Branch,
        Self::Changes,
        Self::Lineage,
        Self::Context,
        Self::Load,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Environment => "environment",
            Self::Branch => "branch",
            Self::Changes => "changes",
            Self::Lineage => "lineage",
            Self::Context => "context",
            Self::Load => "load",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Environment => "Environment and worktree",
            Self::Branch => "Branch and pull request",
            Self::Changes => "Changes",
            Self::Lineage => "Lineage",
            Self::Context => "Context window",
            Self::Load => "Machine load",
        }
    }

    pub fn default_visible(self) -> bool {
        !matches!(self, Self::Context | Self::Load)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContextCardPreferences(BTreeMap<String, bool>);

impl ContextCardPreferences {
    pub fn visible(&self, item: ContextCardItem) -> bool {
        self.0.get(item.id()).copied().unwrap_or_else(|| item.default_visible())
    }

    pub fn set(&mut self, item: ContextCardItem, visible: bool) {
        if visible == item.default_visible() {
            self.0.remove(item.id());
        } else {
            self.0.insert(item.id().to_string(), visible);
        }
    }

    pub fn is_default(&self) -> bool {
        ContextCardItem::ALL.into_iter().all(|item| self.visible(item) == item.default_visible())
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            default_provider: Provider::Claude,
            claude_model: None,
            codex_model: None,
            grok_model: None,
            gemini_model: None,
            claude_effort: None,
            codex_effort: None,
            grok_effort: None,
            gemini_effort: None,
            claude_permission_mode: None,
            grok_permission_mode: None,
            gemini_permission_mode: None,
            codex_approval_policy: "on-request".to_string(),
            codex_sandbox: None,
            nav_collapsed: false,
            nav_width_px: None,
            panel_shown: false,
            context_card_preferences: ContextCardPreferences::default(),
            pinned_threads: Vec::new(),
            open_shelves: Vec::new(),
            confirm_delete: true,
            auto_title: true,
            follow_up: FollowUp::Steer,
            placeholder_suggestions: true,
            reading_size: ReadingSize::STANDARD,
            auto_update_clis: true,
            check_for_updates: true,
            start_at_login: true,
            keep_awake: true,
            visuals: crate::visual::Level::WhenAsked,
            commands: Vec::new(),
            keys: BTreeMap::new(),
            sounds: true,
            done_sound: None,
            needs_you_sound: None,
            claude_sounds: true,
            codex_sounds: true,
            grok_sounds: true,
            gemini_sounds: true,
            system_notifications: true,
            allowance_warnings: vec![80, 95],
            machines: Vec::new(),
            local_environment_enabled: true,
            forge_hosts: ForgeHosts::default(),
            factory_tasks_at_once: crate::factory_board::DEFAULT_LIMIT,
            favourite_models: Vec::new(),
            labs: Labs::default(),
        }
    }
}

impl Settings {
    /// The file's name under the store directory.
    pub const FILE: &str = "settings.json";

    /// Read `<dir>/settings.json`. A missing file is the defaults. A file
    /// that cannot be read or parsed is an error, and stays exactly as it
    /// is: `load` never writes, and the caller keeps the defaults in memory
    /// without saving over the file (the window says so), so a damaged file
    /// is around to be looked at or repaired by hand.
    pub fn load(dir: &Path) -> io::Result<Settings> {
        crate::disk::pump::waits();
        match fs::read(dir.join(Self::FILE)) {
            Ok(bytes) => Self::parse(&bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(error) => Err(error),
        }
    }

    /// The settings a file holds.
    pub fn parse(bytes: &[u8]) -> io::Result<Settings> {
        let mut settings: Settings = serde_json::from_slice(bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        settings.reading_size = ReadingSize::nearest(settings.reading_size.px());
        // A file from before the zoom names one of three sizes; it keeps
        // reading at the size it chose.
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) {
            if value.get("reading_size").is_none() {
                if let Some(old) = value.get("solo_reading_size").and_then(|v| v.as_str()) {
                    // The pixel size each name meant when it was saved (the
                    // old standard was 14): a chosen size is never migrated.
                    settings.reading_size = match old {
                        "comfortable" => ReadingSize(16),
                        "large" => ReadingSize(18),
                        _ => ReadingSize(14),
                    };
                }
            }
        }
        Ok(settings)
    }

    /// Write `<dir>/settings.json` as pretty JSON, creating `dir` if
    /// needed, so that a crash at any moment leaves the old file or the
    /// new one (`disk::replace_file`); a symlinked file keeps its link.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        crate::disk::replace_file(&dir.join(Self::FILE), &self.to_bytes()?)
    }

    pub fn to_bytes(&self) -> io::Result<Vec<u8>> {
        serde_json::to_vec_pretty(self).map_err(io::Error::other)
    }

    pub fn server_defaults(&self) -> ServerDefaults {
        ServerDefaults {
            claude_permission_mode: self.claude_permission_mode.clone(),
            grok_permission_mode: self.grok_permission_mode.clone(),
            gemini_permission_mode: self.gemini_permission_mode.clone(),
            codex_approval_policy: self.codex_approval_policy.clone(),
            codex_sandbox: self.codex_sandbox.clone(),
            placeholder_suggestions: self.placeholder_suggestions,
            auto_title: self.auto_title,
            keep_awake: self.keep_awake,
            factory_tasks_at_once: self.factory_tasks_at_once,
            linked_machines: self.labs.linked_machines,
        }
    }

    pub fn set_server_defaults(&mut self, defaults: ServerDefaults) {
        self.claude_permission_mode = defaults.claude_permission_mode;
        self.grok_permission_mode = defaults.grok_permission_mode;
        self.gemini_permission_mode = defaults.gemini_permission_mode;
        self.codex_approval_policy = defaults.codex_approval_policy;
        self.codex_sandbox = defaults.codex_sandbox;
        self.placeholder_suggestions = defaults.placeholder_suggestions;
        self.auto_title = defaults.auto_title;
        self.keep_awake = defaults.keep_awake;
        self.factory_tasks_at_once = defaults.factory_tasks_at_once;
        self.labs.linked_machines = defaults.linked_machines;
    }

    /// The model choice for `provider`; `None` is that provider's own
    /// default.
    pub fn model_for(&self, provider: Provider) -> Option<&str> {
        match provider {
            Provider::Claude => self.claude_model.as_deref(),
            Provider::Codex => self.codex_model.as_deref(),
            Provider::Grok => self.grok_model.as_deref(),
            Provider::Gemini => self.gemini_model.as_deref(),
        }
    }

    pub fn set_model_for(&mut self, provider: Provider, model: Option<String>) {
        match provider {
            Provider::Claude => self.claude_model = model,
            Provider::Codex => self.codex_model = model,
            Provider::Grok => self.grok_model = model,
            Provider::Gemini => self.gemini_model = model,
        }
    }

    /// The permission mode new Threads on `provider` start in.
    pub fn permission_mode_for(&self, provider: Provider) -> &str {
        resolve_permission_mode(
            provider,
            self.claude_permission_mode.as_deref(),
            &self.codex_approval_policy,
            self.grok_permission_mode.as_deref(),
            self.gemini_permission_mode.as_deref(),
        )
    }

    /// The permission mode in which `provider`'s agent goes on without
    /// asking, short of bypassing every check: Claude's `auto`, Codex's
    /// `never`. What an approval's `Allow and switch to …` moves a Thread
    /// to.
    pub fn auto_mode_for(provider: Provider) -> &'static str {
        match provider {
            Provider::Claude | Provider::Grok => "auto",
            Provider::Codex => "never",
            Provider::Gemini => "auto",
        }
    }

    pub fn effort_for(&self, provider: Provider) -> Option<&str> {
        match provider {
            Provider::Claude => self.claude_effort.as_deref(),
            Provider::Codex => self.codex_effort.as_deref(),
            Provider::Grok => self.grok_effort.as_deref(),
            Provider::Gemini => self.gemini_effort.as_deref(),
        }
    }

    pub fn set_effort_for(&mut self, provider: Provider, effort: Option<String>) {
        match provider {
            Provider::Claude => self.claude_effort = effort,
            Provider::Codex => self.codex_effort = effort,
            Provider::Grok => self.grok_effort = effort,
            Provider::Gemini => self.gemini_effort = effort,
        }
    }

    pub fn is_favourite(&self, provider: Provider, model: &str) -> bool {
        self.favourite_models
            .iter()
            .any(|favourite| favourite.provider == provider && favourite.model == model)
    }

    /// Star `model`, or take its star off.
    pub fn toggle_favourite(&mut self, provider: Provider, model: &str) {
        if self.is_favourite(provider, model) {
            self.favourite_models
                .retain(|favourite| !(favourite.provider == provider && favourite.model == model));
        } else {
            self.favourite_models.push(FavouriteModel {
                provider,
                model: model.to_string(),
            });
        }
    }

    /// Whether a Thread on `provider` plays its sounds: sounds are on and
    /// that provider is not muted.
    pub fn sounds_for(&self, provider: Provider) -> bool {
        self.sounds && self.provider_sounds(provider)
    }

    /// Whether `provider` is unmuted, whatever the switch for all sounds
    /// says.
    pub fn provider_sounds(&self, provider: Provider) -> bool {
        match provider {
            Provider::Claude => self.claude_sounds,
            Provider::Codex => self.codex_sounds,
            Provider::Grok => self.grok_sounds,
            Provider::Gemini => self.gemini_sounds,
        }
    }

    pub fn set_provider_sounds(&mut self, provider: Provider, on: bool) {
        match provider {
            Provider::Claude => self.claude_sounds = on,
            Provider::Codex => self.codex_sounds = on,
            Provider::Grok => self.grok_sounds = on,
            Provider::Gemini => self.gemini_sounds = on,
        }
    }

    /// The operator's own file for `sound`; `None` is the built-in chime.
    pub fn sound_file(&self, sound: Sound) -> Option<&Path> {
        match sound {
            Sound::Done => self.done_sound.as_deref(),
            Sound::NeedsYou => self.needs_you_sound.as_deref(),
        }
    }

    pub fn set_sound_file(&mut self, sound: Sound, file: Option<PathBuf>) {
        match sound {
            Sound::Done => self.done_sound = file,
            Sound::NeedsYou => self.needs_you_sound = file,
        }
    }
}

/// Pins as saved: each a `SavedThread`, or a bare id from before pins
/// named their machine, which reads as this computer's (ADR 0045).
fn saved_pins<'de, D: serde::Deserializer<'de>>(pins: D) -> Result<Vec<SavedThread>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Pin {
        Saved(SavedThread),
        Bare(ThreadId),
    }
    Ok(Vec::<Pin>::deserialize(pins)?
        .into_iter()
        .map(|pin| match pin {
            Pin::Saved(saved) => saved,
            Pin::Bare(thread) => SavedThread {
                machine: MachineKey(None),
                thread,
            },
        })
        .collect())
}

/// What every new Session is started with beyond the Thread's own choice:
/// the operator's permission, sandbox and effort defaults, read from
/// Settings and shared between the window (which edits them) and the
/// spawner (which reads them at each spawn — so a change applies to the
/// next Session). A Thread's own effort, once chosen, wins over the
/// default.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SessionDefaults {
    pub claude_permission_mode: Option<String>,
    pub codex_approval_policy: Option<String>,
    pub codex_sandbox: Option<String>,
    pub claude_effort: Option<String>,
    pub codex_effort: Option<String>,
    pub grok_effort: Option<String>,
    pub gemini_effort: Option<String>,
    pub grok_permission_mode: Option<String>,
    pub gemini_permission_mode: Option<String>,
    pub placeholder_suggestions: bool,
    /// How readily agents are offered `show_visual` (Settings).
    pub visuals: crate::visual::Level,
    /// Settings › Labs › Linked machines: Sessions started while it is on
    /// are offered the Delegate tools (`api::tools`).
    pub linked_machines: bool,
}

impl SessionDefaults {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            claude_permission_mode: settings.claude_permission_mode.clone(),
            codex_approval_policy: Some(settings.codex_approval_policy.clone())
                .filter(|policy| !policy.is_empty()),
            codex_sandbox: settings.codex_sandbox.clone(),
            claude_effort: settings.claude_effort.clone(),
            codex_effort: settings.codex_effort.clone(),
            grok_effort: settings.grok_effort.clone(),
            gemini_effort: settings.gemini_effort.clone(),
            grok_permission_mode: settings.grok_permission_mode.clone(),
            gemini_permission_mode: settings.gemini_permission_mode.clone(),
            placeholder_suggestions: settings.placeholder_suggestions,
            visuals: settings.visuals,
            linked_machines: settings.labs.linked_machines,
        }
    }

    /// The effort a spawn on `provider` gets when the Thread chose none.
    pub fn effort_for(&self, provider: Provider) -> Option<String> {
        match provider {
            Provider::Claude => self.claude_effort.clone(),
            Provider::Codex => self.codex_effort.clone(),
            Provider::Grok => self.grok_effort.clone(),
            Provider::Gemini => self.gemini_effort.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh scratch directory for one test's settings file.
    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferrite-settings-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The names in `dir`, sorted.
    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Every field set away from its default, so a round trip that drops
    /// any one of them shows.
    fn everything_changed() -> Settings {
        Settings {
            default_provider: Provider::Codex,
            claude_model: Some("claude-fable-5-1".to_string()),
            codex_model: Some("gpt-5.4".to_string()),
            grok_model: Some("grok-4.5".to_string()),
            gemini_model: Some("gemini-4-carbon".to_string()),
            claude_effort: Some("max".to_string()),
            codex_effort: Some("high".to_string()),
            grok_effort: Some("low".to_string()),
            gemini_effort: Some("xhigh".to_string()),
            claude_permission_mode: Some("acceptEdits".to_string()),
            grok_permission_mode: Some("acceptEdits".to_string()),
            gemini_permission_mode: Some("accept-edits".to_string()),
            codex_approval_policy: "never".to_string(),
            codex_sandbox: Some("workspace-write".to_string()),
            nav_collapsed: true,
            nav_width_px: Some(320.0),
            panel_shown: true,
            context_card_preferences: ContextCardPreferences(BTreeMap::from([
                ("environment".to_string(), false),
                ("usage".to_string(), true),
            ])),
            pinned_threads: vec![SavedThread {
                machine: MachineKey(Some("me@box".into())),
                thread: ThreadId::new(7),
            }],
            open_shelves: vec![NavShelf::Working, NavShelf::Parked],
            confirm_delete: false,
            auto_title: false,
            follow_up: FollowUp::Queue,
            placeholder_suggestions: false,
            reading_size: ReadingSize(18),
            auto_update_clis: false,
            check_for_updates: false,
            start_at_login: false,
            keep_awake: false,
            visuals: crate::visual::Level::Automatic,
            commands: vec![crate::user_commands::UserCommand {
                name: "run tests".to_string(),
                run: crate::user_commands::Run::Shell("cargo test".to_string()),
                output: crate::user_commands::Output::Reader,
            }],
            keys: BTreeMap::from([
                ("palette::Toggle".to_string(), Some("cmd-p".to_string())),
                ("cockpit::ToggleNav".to_string(), None),
            ]),
            sounds: false,
            done_sound: Some(PathBuf::from("/sounds/done.aiff")),
            needs_you_sound: Some(PathBuf::from("/sounds/needs-you.aiff")),
            claude_sounds: false,
            codex_sounds: false,
            grok_sounds: false,
            gemini_sounds: false,
            system_notifications: false,
            allowance_warnings: vec![90],
            local_environment_enabled: false,
            machines: vec![crate::machine::Machine {
                name: "build box".into(),
                enabled: false,
                sync_setup: false,
                ..crate::machine::Machine::new("me@build.example.com")
            }],
            forge_hosts: ForgeHosts {
                github: Some("ghe.corp.example".into()),
                gitlab: None,
                azure_devops: None,
            },
            factory_tasks_at_once: 5,
            favourite_models: vec![FavouriteModel {
                provider: Provider::Codex,
                model: "gpt-5.6".into(),
            }],
            labs: Labs {
                linked_machines: true,
            },
        }
    }

    #[test]
    fn saved_settings_load_back_unchanged() {
        let dir = scratch("round-trip").join("store");
        let settings = everything_changed();

        settings.save(&dir).unwrap();

        assert_eq!(Settings::load(&dir).unwrap(), settings);
        // Pretty JSON, and only the file — the tmp was renamed over.
        let text = fs::read_to_string(dir.join(Settings::FILE)).unwrap();
        assert!(
            text.contains("\n  \"default_provider\": \"codex\""),
            "{text}"
        );
        assert_eq!(entries(&dir), [Settings::FILE], "the temp was renamed over");
    }

    /// The panel starts closed, but a file that chose to show it (any file
    /// saved while the default was open) keeps it shown.
    #[test]
    fn a_saved_panel_choice_outlives_the_closed_default() {
        let dir = scratch("panel-shown");
        fs::write(dir.join(Settings::FILE), r#"{"panel_shown": true}"#).unwrap();
        assert!(Settings::load(&dir).unwrap().panel_shown);

        fs::write(dir.join(Settings::FILE), "{}").unwrap();
        assert!(!Settings::load(&dir).unwrap().panel_shown);
    }

    /// A pin saved as a bare id, before pins named their machine, is this
    /// computer's Thread; one saved since keeps its machine.
    #[test]
    fn pins_saved_before_machines_read_as_this_computers() {
        let dir = scratch("bare-pins");
        fs::write(
            dir.join(Settings::FILE),
            r#"{"pinned_threads": [7, {"machine": "me@box", "thread": 3}]}"#,
        )
        .unwrap();
        assert_eq!(
            Settings::load(&dir).unwrap().pinned_threads,
            [
                SavedThread {
                    machine: MachineKey(None),
                    thread: ThreadId::new(7),
                },
                SavedThread {
                    machine: MachineKey(Some("me@box".into())),
                    thread: ThreadId::new(3),
                },
            ]
        );
    }

    /// A file from before the one list (its Project folds, its sort and
    /// the bell's sections) still loads, with every shelf folded.
    #[test]
    fn a_tree_era_file_loads_with_its_shelves_folded() {
        let dir = scratch("tree-era");
        fs::write(
            dir.join(Settings::FILE),
            r#"{"folded_projects": [3], "thread_list_order": "attention",
                "activity_shows": {"priority": false, "pinned": true}}"#,
        )
        .unwrap();
        assert_eq!(Settings::load(&dir).unwrap(), Settings::default());
    }

    #[test]
    fn a_missing_file_or_directory_is_the_defaults() {
        let dir = scratch("missing");

        assert_eq!(Settings::load(&dir).unwrap(), Settings::default());
        assert_eq!(
            Settings::load(&dir.join("nowhere")).unwrap(),
            Settings::default()
        );
        assert!(!dir.join(Settings::FILE).exists(), "load never writes");
    }

    #[test]
    fn the_defaults_are_the_documented_ones() {
        assert!(Settings::default().local_environment_enabled);
        let settings = Settings::default();

        assert_eq!(settings.default_provider, Provider::Claude);
        assert_eq!(settings.claude_model, None);
        assert_eq!(settings.codex_model, None);
        assert_eq!(settings.claude_effort, None);
        assert_eq!(settings.codex_effort, None);
        assert_eq!(settings.claude_permission_mode, None);
        assert_eq!(settings.codex_approval_policy, "on-request");
        assert_eq!(settings.codex_sandbox, None);
        assert!(!settings.nav_collapsed);
        assert!(!settings.panel_shown, "the panel starts closed");
        assert!(settings.open_shelves.is_empty(), "every shelf starts folded");
        assert!(settings.confirm_delete);
        assert!(settings.auto_title);
        assert!(settings.keep_awake);
        assert!(settings.placeholder_suggestions);
        assert_eq!(settings.reading_size, ReadingSize::STANDARD);
        assert!(settings.sounds);
        assert_eq!(settings.sound_file(Sound::Done), None);
        assert_eq!(settings.sound_file(Sound::NeedsYou), None);
        assert!(settings.sounds_for(Provider::Claude) && settings.sounds_for(Provider::Codex));
        assert!(settings.system_notifications);
        assert_eq!(settings.allowance_warnings, [80, 95]);
    }

    #[test]
    fn server_defaults_permission_mode_matches_settings_for_every_provider() {
        let default_settings = Settings::default();
        let default_server = ServerDefaults::default();
        for provider in Provider::ALL {
            assert_eq!(
                default_server.permission_mode_for(provider),
                default_settings.permission_mode_for(provider)
            );
        }

        let custom = Settings {
            claude_permission_mode: Some("bypassPermissions".into()),
            codex_approval_policy: "never".into(),
            grok_permission_mode: Some("auto".into()),
            gemini_permission_mode: Some("dangerously-skip-permissions".into()),
            ..Settings::default()
        };
        let custom_server = custom.server_defaults();
        for provider in Provider::ALL {
            assert_eq!(
                custom_server.permission_mode_for(provider),
                custom.permission_mode_for(provider)
            );
        }
    }

    /// A provider's mute silences only its own Threads, and turning sounds
    /// off silences every provider without forgetting the mutes.
    #[test]
    fn sounds_mute_per_provider_and_all_at_once() {
        let mut settings = Settings::default();
        settings.set_provider_sounds(Provider::Codex, false);
        assert!(settings.sounds_for(Provider::Claude));
        assert!(!settings.sounds_for(Provider::Codex));
        settings.sounds = false;
        assert!(!settings.sounds_for(Provider::Claude));
        settings.sounds = true;
        assert!(!settings.sounds_for(Provider::Codex), "the mute was kept");

        settings.set_sound_file(Sound::NeedsYou, Some(PathBuf::from("/tmp/ping.aiff")));
        assert_eq!(
            settings.sound_file(Sound::NeedsYou),
            Some(Path::new("/tmp/ping.aiff"))
        );
        assert_eq!(settings.sound_file(Sound::Done), None);
    }

    /// The zoom steps one size at a time and stops at either end; a file
    /// saying a size between steps reads as the nearest.
    #[test]
    fn the_reading_size_steps_and_stops_at_its_ends() {
        let standard = ReadingSize::STANDARD;
        assert_eq!(standard.px(), 13, "the standard is the look's body 13");
        assert_eq!(standard.step(1).px(), 14);
        assert_eq!(standard.step(-1).px(), 12);
        assert_eq!(standard.step(4).px(), 18);
        // A saved size is read as it was saved, never migrated.
        assert_eq!(ReadingSize::nearest(14).px(), 14);
        assert_eq!(ReadingSize::LARGEST.step(1), ReadingSize::LARGEST);
        assert_eq!(ReadingSize::SMALLEST.step(-1), ReadingSize::SMALLEST);
        assert_eq!(ReadingSize::nearest(17).px(), 16);
        assert_eq!(ReadingSize::nearest(99), ReadingSize::LARGEST);
    }

    /// A settings file from before the zoom keeps its chosen size.
    #[test]
    fn an_old_reading_size_carries_over() {
        for (old, px) in [("standard", 14), ("comfortable", 16), ("large", 18)] {
            let dir = scratch(&format!("legacy-reading-{old}"));
            fs::write(
                dir.join(Settings::FILE),
                format!("{{\"solo_reading_size\": \"{old}\"}}"),
            )
            .unwrap();
            assert_eq!(Settings::load(&dir).unwrap().reading_size.px(), px, "{old}");
        }
    }

    /// A corrupt file is refused, saying why, and stays exactly as it was:
    /// the caller runs on the defaults without saving over it.
    #[test]
    fn a_corrupt_file_is_refused_and_left_untouched() {
        let dir = scratch("corrupt");
        let path = dir.join(Settings::FILE);
        let garbage = b"{\"default_provider\": \"codex\", ";
        fs::write(&path, garbage).unwrap();

        let error = Settings::load(&dir).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("EOF"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), garbage);
        assert_eq!(entries(&dir), [Settings::FILE], "load never writes");
        // A wrong type is corrupt too: no half-read where one field lands
        // and the rest silently default.
        fs::write(
            &path,
            br#"{"nav_collapsed": "yes", "confirm_delete": false}"#,
        )
        .unwrap();
        assert!(Settings::load(&dir).is_err());
    }

    /// A setting Ferrite no longer has (the retired usage meter style,
    /// smart filtering — the nav's Attention list is always on now) is
    /// ignored: the rest of the file still loads.
    #[test]
    fn a_retired_setting_is_ignored() {
        let dir = scratch("retired");
        fs::write(
            dir.join(Settings::FILE),
            br#"{"usage_meter_style": "rings", "smart_filtering": true, "confirm_delete": false}"#,
        )
        .unwrap();
        assert_eq!(
            Settings::load(&dir).unwrap(),
            Settings {
                confirm_delete: false,
                ..Settings::default()
            }
        );
    }

    /// An unreadable file — here a directory squatting at its path — is
    /// refused too, never mistaken for a missing one.
    #[test]
    fn an_unreadable_file_is_refused() {
        let dir = scratch("unreadable");
        fs::create_dir_all(dir.join(Settings::FILE)).unwrap();

        assert!(Settings::load(&dir).is_err());
    }

    /// A settings file symlinked elsewhere (a dotfiles repo) is saved
    /// through the link: the link stays, its target changes.
    #[cfg(unix)]
    #[test]
    fn save_writes_through_a_symlink() {
        let dir = scratch("symlink");
        let elsewhere = scratch("symlink-target").join("ferrite.json");
        fs::write(&elsewhere, b"{}").unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.join(Settings::FILE)).unwrap();

        let changed = everything_changed();
        changed.save(&dir).unwrap();

        let link = fs::symlink_metadata(dir.join(Settings::FILE)).unwrap();
        assert!(link.file_type().is_symlink(), "the link survives");
        assert_eq!(Settings::load(&dir).unwrap(), changed);
        assert_eq!(
            fs::read(&elsewhere).unwrap(),
            serde_json::to_vec_pretty(&changed).unwrap()
        );
    }

    /// A link whose target is gone is refused, not replaced by a plain
    /// file: the operator's link stays for them to mend.
    #[cfg(unix)]
    #[test]
    fn save_refuses_a_dangling_symlink() {
        let dir = scratch("dangling");
        let gone = dir.join("gone").join("ferrite.json");
        std::os::unix::fs::symlink(&gone, dir.join(Settings::FILE)).unwrap();

        assert!(everything_changed().save(&dir).is_err());

        let link = fs::symlink_metadata(dir.join(Settings::FILE)).unwrap();
        assert!(link.file_type().is_symlink(), "the link survives");
        assert!(!gone.exists());
    }

    /// A field this build does not know is ignored, so a file from a newer
    /// Ferrite still loads.
    #[test]
    fn an_unknown_field_is_ignored() {
        let dir = scratch("unknown-field");
        fs::write(
            dir.join(Settings::FILE),
            br#"{"default_provider": "codex", "future_knob": {"deep": [1, 2]}}"#,
        )
        .unwrap();

        let loaded = Settings::load(&dir).unwrap();

        assert_eq!(loaded.default_provider, Provider::Codex);
        assert_eq!(
            loaded,
            Settings {
                default_provider: Provider::Codex,
                ..Settings::default()
            }
        );
    }

    /// A file naming only some fields takes the defaults for the rest.
    #[test]
    fn a_partial_file_fills_in_the_defaults() {
        let dir = scratch("partial");
        fs::write(
            dir.join(Settings::FILE),
            br#"{"nav_collapsed": true, "codex_approval_policy": "untrusted"}"#,
        )
        .unwrap();

        let loaded = Settings::load(&dir).unwrap();

        assert_eq!(
            loaded,
            Settings {
                nav_collapsed: true,
                codex_approval_policy: "untrusted".to_string(),
                ..Settings::default()
            }
        );
        // The file is untouched by the load — the defaults were not written
        // back into it.
        assert_eq!(
            fs::read(dir.join(Settings::FILE)).unwrap(),
            br#"{"nav_collapsed": true, "codex_approval_policy": "untrusted"}"#
        );
    }

    #[test]
    fn save_creates_the_directory_and_replaces_the_file_atomically() {
        let dir = scratch("create-dir").join("deeper").join("store");
        assert!(!dir.exists());

        Settings::default().save(&dir).unwrap();
        assert_eq!(Settings::load(&dir).unwrap(), Settings::default());

        let changed = everything_changed();
        changed.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir).unwrap(), changed);
        assert_eq!(entries(&dir), [Settings::FILE], "the temp was renamed over");
    }

    #[test]
    fn model_is_kept_per_provider() {
        let mut settings = Settings::default();
        assert_eq!(settings.model_for(Provider::Claude), None);
        assert_eq!(settings.model_for(Provider::Codex), None);

        settings.set_model_for(Provider::Claude, Some("sonnet".to_string()));
        assert_eq!(settings.model_for(Provider::Claude), Some("sonnet"));
        assert_eq!(settings.model_for(Provider::Codex), None);
        assert_eq!(settings.claude_model.as_deref(), Some("sonnet"));

        settings.set_model_for(Provider::Codex, Some("gpt-5.4".to_string()));
        settings.set_model_for(Provider::Claude, None);
        assert_eq!(settings.model_for(Provider::Claude), None);
        assert_eq!(settings.model_for(Provider::Codex), Some("gpt-5.4"));
    }

    #[test]
    fn context_card_preferences_keep_only_explicit_departures_from_defaults() {
        let mut prefs = ContextCardPreferences::default();
        assert!(prefs.is_default());
        for item in ContextCardItem::ALL {
            assert_eq!(prefs.visible(item), !matches!(item, ContextCardItem::Context | ContextCardItem::Load));
        }
        prefs.set(ContextCardItem::Environment, false);
        prefs.set(ContextCardItem::Context, true);
        assert!(!prefs.is_default());
        let json = serde_json::to_value(&prefs).unwrap();
        assert_eq!(json, serde_json::json!({"environment": false, "context": true}));
        assert_eq!(serde_json::from_value::<ContextCardPreferences>(json).unwrap(), prefs);
        prefs.set(ContextCardItem::Environment, true);
        prefs.set(ContextCardItem::Context, false);
        assert_eq!(serde_json::to_string(&prefs).unwrap(), "{}");
        assert!(prefs.is_default());
    }

    #[test]
    fn effort_is_kept_per_provider() {
        let mut settings = Settings::default();
        assert_eq!(settings.effort_for(Provider::Claude), None);
        assert_eq!(settings.effort_for(Provider::Codex), None);

        settings.set_effort_for(Provider::Claude, Some("high".to_string()));
        assert_eq!(settings.effort_for(Provider::Claude), Some("high"));
        assert_eq!(settings.effort_for(Provider::Codex), None);
        assert_eq!(settings.claude_effort.as_deref(), Some("high"));

        settings.set_effort_for(Provider::Codex, Some("ultra".to_string()));
        settings.set_effort_for(Provider::Claude, None);
        assert_eq!(settings.effort_for(Provider::Claude), None);
        assert_eq!(settings.effort_for(Provider::Codex), Some("ultra"));
    }

    /// Every provider names its own auto mode: the switch never branches on
    /// a provider in the window.
    #[test]
    fn each_provider_has_an_auto_mode_among_its_modes() {
        assert_eq!(Settings::auto_mode_for(Provider::Claude), "auto");
        assert_eq!(Settings::auto_mode_for(Provider::Codex), "never");
    }
}

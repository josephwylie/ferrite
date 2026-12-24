//! How Ferrite starts Sessions: the production `Spawner` adapter over the
//! two provider CLIs, and the process-memory sampler the watchdog reads.
//! The app's scripted demo Sessions are their own adapter, in its `demo` —
//! both hand the pump the same `Receiver<SessionEvent>`.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use crate::engine::{Preparation, RssSampler, SpawnRequest, Spawner};
use ferrite_core::memory::rss_bytes;
use ferrite_core::provider::Provider;
use crate::providers::endpoint::Reached;
use crate::providers::{
    AcpConfig, AcpSession, Backing, ClaudeConfig, ClaudeSession, CodexConfig, CodexSession,
    ResumeRefused, Session,
};
use ferrite_core::account::Account;
use ferrite_core::endpoint::{Address, EndpointName, GivenBack, Served};
use crate::session::{SessionLifecycle, Starting};
use ferrite_core::runtime_mode::RuntimeMode;
use ferrite_core::settings::SessionDefaults;
use ferrite_core::ThreadId;

/// One Session may hold this much before the watchdog replaces it. Generous:
/// a busy agent legitimately grows, and a restart costs the operator context.
pub const RSS_LIMIT: u64 = 4 * 1024 * 1024 * 1024;

/// The accounts this machine holds (ADR 0055, ADR 0056): the Server keeps
/// them.
pub trait Credentials: Send + Sync {
    /// What a Claude Session on `id` runs on here: its token, or its
    /// Endpoint and key; or, when this machine has none, why, in words that
    /// name the account and the machine.
    fn backing(&self, id: &ferrite_core::account::AccountId) -> Result<Backing, String>;
}

/// The places on self-hosted servers (ADR 0057): the Server keeps them,
/// at the server's home or from another computer.
pub trait Places: Send + Sync {
    /// Take a place on the Endpoint `name`, at `address`, for a Session
    /// here, telling `starting` what it waits on: the place, or why not, in
    /// words. A wait ends once `starting` is cancelled.
    fn take(&self, name: &EndpointName, address: &Address, starting: &Starting) -> Result<Box<dyn Place>, String>;
}

/// A place a Session holds on its self-hosted server for as long as it
/// runs, given back when dropped as `GivenBack::Ended`.
pub trait Place: Send {
    /// Where its CLI reaches the server: its own address, or a listener
    /// here carrying each connection to its home.
    fn address(&self) -> &Address;
    /// Whether another waits for it, or it is lost.
    fn wanted(&self) -> bool;
    /// The computer its connections are carried through, which a refusal
    /// names in place of the listener here.
    fn through(&self) -> Option<&str> {
        None
    }
    /// Give it back now, as `why` says.
    fn give_back(self: Box<Self>, why: GivenBack) {
        let _ = why;
    }
}

/// How the app starts Sessions: the Thread's stored choice becomes a
/// provider CLI process working in its binding.
pub struct Spawn {
    /// Thread-bound browser channel; provider adaptation is installed by #194.
    pub browser: Option<ferrite_core::browser::Client>,
    pub defaults: Arc<Mutex<SessionDefaults>>,
    /// What answers an agent's `show_visual` with a screenshot (the app's
    /// off-screen browser, `visual::renderer`). `None`: the tool isn't offered.
    pub renderer: Option<Arc<dyn ferrite_core::visual::Renderer>>,
    /// The Server's API socket, told to each agent (`FERRITE_SOCKET`) so it
    /// can drive other Threads (ADR 0027). `None` where there is no API.
    pub api: Option<PathBuf>,
    /// Where a Thread's own tools are answered (`api::tools`): every
    /// Thread's PR watch, and an owned one's Factory tools. `None`: they are
    /// not offered, and its agent uses the CLI.
    pub api_tools: Option<crate::api::tools::Tools>,
    /// The tokens of the accounts this machine holds. `None`: it holds
    /// none, and a Session on a held account does not start.
    pub credentials: Option<Arc<dyn Credentials>>,
    /// The places on self-hosted servers. `None`: a served model's Session
    /// starts on its server as it answers, with no line and no wake.
    pub places: Option<Arc<dyn Places>>,
}

impl Spawn {
    pub fn new(
        defaults: Arc<Mutex<SessionDefaults>>,
        renderer: Option<Arc<dyn ferrite_core::visual::Renderer>>,
    ) -> Self {
        Self {
            defaults,
            renderer,
            browser: None,
            api: None,
            api_tools: None,
            credentials: None,
            places: None,
        }
    }

    /// What a Claude Session runs on, and the model its CLI is told: the
    /// one rule every start passes. A served model runs on its own
    /// Endpoint alone, told its id there; a plain one on the CLI's sign-in
    /// or a held subscription, never on an Endpoint. Anything else, and an
    /// account this machine lacks, fails the start in words, and nothing
    /// falls back: the CLI's sign-in would draw on another account unseen,
    /// and a subscription's token must never reach a self-hosted server.
    fn backing(&self, served: Option<Served<'_>>, model: Option<&str>, account: &Account) -> io::Result<(Backing, Option<String>)> {
        let refused = |words: String| Err(io::Error::other(words));
        let held = |id: &ferrite_core::account::AccountId| {
            let credentials = self.credentials.as_ref().ok_or_else(|| {
                io::Error::other(format!(
                    "This Thread runs on {}, and this window holds no accounts.",
                    id.as_str()
                ))
            })?;
            credentials.backing(id).map_err(io::Error::other)
        };
        match (served, account) {
            (Some(served), Account::Held(id)) if *id == served.endpoint.account_id() => match held(id)? {
                backing @ Backing::Endpoint { .. } => Ok((backing, Some(served.model.to_owned()))),
                _ => refused(format!("{} is a Claude subscription, not a self-hosted server.", id.as_str())),
            },
            (Some(served), _) => refused(format!(
                "{} is served by {}, so it runs on that server alone, never on another account.",
                served.endpoint.model(served.model),
                served.endpoint
            )),
            (None, Account::Cli) => Ok((Backing::Cli, model.map(str::to_owned))),
            (None, Account::Held(id)) => match held(id)? {
                Backing::Endpoint { name, .. } => refused(format!("{name} is a self-hosted server: pick one of its models.")),
                backing => Ok((backing, model.map(str::to_owned))),
            },
        }
    }

    /// The tool as this spawn offers it: the operator's level and the
    /// renderer (none without one).
    fn visuals(&self, level: ferrite_core::visual::Level) -> Option<ferrite_core::visual::Visuals> {
        self.renderer
            .clone()
            .map(|renderer| ferrite_core::visual::Visuals { level, renderer })
    }
}

impl Spawner for Spawn {
    fn discover_sessions(
        &mut self,
        roots: Vec<(Provider, std::path::PathBuf)>,
        cap: usize,
    ) -> Option<Receiver<io::Result<ferrite_core::session_file::Found>>> {
        let (tx, rx) = ferrite_core::doorbell::channel();
        std::thread::Builder::new()
            .name("ferrite-session-discovery".into())
            .spawn(move || {
                let looked = roots.iter().map(|(_, root)| root.clone()).collect();
                let mut rows = Vec::new();
                for (provider, root) in roots {
                    let discovered = match provider {
                        Provider::Claude => crate::providers::claude_sessions(&root, cap),
                        Provider::Codex => {
                            let program = crate::providers::discover::program(provider);
                            crate::providers::codex_sessions(&program, cap)
                        }
                        Provider::Grok | Provider::Gemini => Ok(Vec::new()),
                    };
                    match discovered {
                        Ok(found) => rows.extend(found),
                        Err(error) => {
                            ferrite_core::log!("native session discovery failed: {error}");
                            rows.extend(ferrite_core::session_file::candidates(&[(provider, root)], cap));
                        }
                    }
                }
                rows.sort_by_key(|row| std::cmp::Reverse(row.modified));
                rows.truncate(cap);
                let _ = tx.send(Ok(ferrite_core::session_file::Found {
                    sessions: rows,
                    roots: looked,
                }));
            })
            .ok()?;
        Some(rx)
    }

    fn suggest(
        &mut self,
        request: crate::suggest::Request,
        replies: ferrite_core::doorbell::Sender<crate::suggest::Suggestion>,
    ) {
        crate::suggest::spawn(request, replies);
    }

    fn title(
        &mut self,
        job: crate::titler::Job,
        replies: ferrite_core::doorbell::Sender<crate::titler::Titled>,
    ) {
        crate::titler::write(job, replies);
    }

    fn discover_commands(
        &mut self,
        provider: Provider,
        cwd: &std::path::Path,
    ) -> Option<ferrite_core::Discovery> {
        let (tx, rx) = ferrite_core::doorbell::channel();
        let failures = tx.clone();
        let cwd = cwd.to_path_buf();
        if let Err(error) = std::thread::Builder::new()
            .name("ferrite-command-discovery".into())
            .spawn(move || {
                let program = crate::providers::discover::program(provider);
                let _ = tx.send(crate::providers::commands::list(&program, provider, &cwd));
            })
        {
            let _ = failures.send(Err(error));
        }
        Some(rx)
    }

    fn discover_models(
        &mut self,
    ) -> Option<std::sync::mpsc::Receiver<(Provider, Vec<ferrite_core::ModelInfo>)>> {
        let (tx, rx) = ferrite_core::doorbell::channel();
        // Claude announces its menu only at initialize, so without this a
        // new Claude model reached the pickers only once some Thread's
        // Session had started on the CLI that knows it.
        let claude = tx.clone();
        std::thread::Builder::new()
            .name("ferrite-claude-model-discovery".into())
            .spawn(move || {
                let program = crate::providers::discover::program(Provider::Claude);
                let cwd = std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(std::env::temp_dir);
                match crate::providers::commands::claude_models(&program, &cwd) {
                    Ok(models) => {
                        let _ = claude.send((Provider::Claude, models));
                    }
                    Err(error) => ferrite_core::log!("could not discover Claude models: {error}"),
                }
            })
            .ok()?;
        let acp = tx.clone();
        std::thread::Builder::new()
            .name("ferrite-model-discovery".into())
            .spawn(move || {
                let program = crate::providers::discover::program(Provider::Codex);
                match crate::providers::codex_models(&program) {
                    Ok(models) => {
                        let _ = tx.send((Provider::Codex, models));
                    }
                    Err(error) => ferrite_core::log!("could not discover Codex models: {error}"),
                }
            })
            .ok()?;
        std::thread::Builder::new()
            .name("ferrite-acp-model-discovery".into())
            .spawn(move || {
                for provider in [Provider::Grok, Provider::Gemini] {
                    let program = crate::providers::discover::program(provider);
                    match crate::providers::acp::list_models(provider, &program) {
                        Ok(models) => {
                            let _ = acp.send((provider, models));
                        }
                        Err(error) => ferrite_core::log!("could not discover {provider} models: {error}"),
                    }
                }
            })
            .ok()?;
        Some(rx)
    }

    fn spawn(&mut self, request: SpawnRequest) -> io::Result<Box<dyn Session>> {
        self.config(request)?
            .spawn(&Starting::default())
            .map(|session| session as Box<dyn Session>)
    }

    fn thaw(
        &mut self,
        request: SpawnRequest,
        handoff: crate::providers::handoff::SessionHandoff,
    ) -> io::Result<Box<dyn Session>> {
        let mut config = self.config(request)?;
        config.leave_out_cwd();
        config.thaw(handoff)
    }

    fn default_effort(&self, provider: Provider) -> Option<String> {
        self.defaults.lock().ok()?.effort_for(provider)
    }

    fn start(&mut self, request: SpawnRequest) -> io::Result<SessionLifecycle> {
        self.start_after(Box::new(|| Ok(())), request)
    }

    /// The preparation runs on the spawning thread, ahead of the CLI: a
    /// revived Thread's stagger and git calls never hold the window.
    fn start_after(
        &mut self,
        prepare: Preparation,
        request: SpawnRequest,
    ) -> io::Result<SessionLifecycle> {
        let mut config = self.config(request)?;
        SessionLifecycle::background(move |starting| {
            prepare()?;
            config.leave_out_cwd();
            config.spawn(starting)
        })
    }
}

/// Everything a spawn needs, resolved on the UI thread (the defaults are
/// read at the moment of the request, as before) and carried to the
/// spawning thread.
enum SessionConfig {
    /// With the places a served model's Session takes one of.
    Claude(ClaudeConfig, Option<Arc<dyn Places>>),
    Codex(CodexConfig),
    Acp(AcpConfig),
}

impl SessionConfig {
    /// Leave out of the Session's additional directories those its cwd is
    /// in, however it is spelled: the disk says which.
    fn leave_out_cwd(&mut self) {
        let (cwd, directories) = match self {
            SessionConfig::Claude(config, _) => (&config.cwd, &mut config.additional_directories),
            SessionConfig::Codex(config) => (&config.cwd, &mut config.additional_directories),
            SessionConfig::Acp(config) => (&config.cwd, &mut config.additional_directories),
        };
        if directories.is_empty() {
            return;
        }
        if let Some(cwd) = cwd.as_deref().and_then(|cwd| ferrite_core::disk::canonicalize(cwd).ok()) {
            directories.retain(|directory| !cwd.starts_with(directory));
        }
    }

    /// Start it, telling `starting` what it waits on first. A served
    /// model's Session takes its place on its server, which may wait for a
    /// slot or for the server to wake, then asks the server through the
    /// address its CLI is given whether it serves the model.
    fn spawn(self, starting: &Starting) -> io::Result<Box<dyn Session + Send>> {
        match self {
            SessionConfig::Claude(mut config, places) => {
                let place = served(&mut config, places.as_ref(), starting)?;
                let resuming = config.resume.is_some();
                let mut session = ClaudeSession::spawn(config)
                    .map_err(|e| ResumeRefused::error(resuming, e.to_string()))?;
                session.hold(place);
                // Before the operator can type `@`: a fresh CLI answers its
                // first file search from no index.
                session.warm_file_index();
                Ok(Box::new(session))
            }
            SessionConfig::Codex(config) => {
                let resuming = config.resume.is_some();
                let session = CodexSession::spawn(config)
                    .map_err(|e| ResumeRefused::error(resuming, e.to_string()))?;
                Ok(Box::new(session))
            }
            SessionConfig::Acp(config) => {
                let resuming = config.resume.is_some();
                let session = AcpSession::spawn(config)
                    .map_err(|e| ResumeRefused::error(resuming, e.to_string()))?;
                Ok(Box::new(session))
            }
        }
    }

    /// The Session `handoff` froze, around its own process: built from the
    /// same config a spawn would use, its tools and visuals included.
    fn thaw(
        self,
        handoff: crate::providers::handoff::SessionHandoff,
    ) -> io::Result<Box<dyn Session>> {
        let handoff = handoff.into_cli()?;
        match self {
            SessionConfig::Claude(config, _) => Ok(Box::new(ClaudeSession::thaw(config, handoff)?)),
            SessionConfig::Codex(config) => Ok(Box::new(CodexSession::thaw(config, handoff)?)),
            SessionConfig::Acp(config) => Ok(Box::new(AcpSession::thaw(config, handoff)?)),
        }
    }
}

/// For a served model's Session, before its CLI starts: take its place,
/// and ask its server, through the address its CLI is given, whether it
/// serves the model. The CLI runs with the operator's context window, else
/// the one the model reports. The place, held for the Session's life.
fn served(config: &mut ClaudeConfig, places: Option<&Arc<dyn Places>>, starting: &Starting) -> io::Result<Option<Box<dyn Place>>> {
    let Backing::Endpoint { name, address, key, context } = &mut config.backing else {
        return Ok(None);
    };
    let mut place = None;
    if let Some(places) = places {
        let taken = places.take(name, address, starting).map_err(io::Error::other)?;
        starting.wait(None);
        *address = taken.address().clone();
        place = Some(taken);
    }
    let model = config.model.as_deref().unwrap_or_default();
    let reached = match place.as_ref().and_then(|place| place.through()) {
        Some(home) => Reached::Through(home),
        None => Reached::At(address),
    };
    let reported = crate::providers::endpoint::ready(name, address, reached, key, model).map_err(io::Error::other)?;
    *context = context.or(reported);
    Ok(place)
}

impl Spawn {
    fn config(&self, request: SpawnRequest) -> io::Result<SessionConfig> {
        // A model written as a served one runs on its Endpoint or not at
        // all, on every provider.
        let served = Served::of(request.provider, request.model).map_err(io::Error::other)?;
        // The Thread's workspace binding decides where the Session works; a
        // Thread from before bindings falls back to where Ferrite started.
        let cwd = request
            .cwd
            .map(|dir| dir.to_path_buf())
            .or_else(|| std::env::current_dir().ok());
        let model = request.model.map(|model| model.to_string());
        let resume = request.resume.map(|target| target.to_string());
        let name = request.name.map(|name| name.to_string());
        let additional_directories = request.additional_directories;
        let args = request.launch.args.to_vec();
        let env: Vec<(String, std::ffi::OsString)> = request
            .thread
            .map(|thread| crate::api::caller_environment(thread, self.api.as_deref()))
            .into_iter()
            .flatten()
            .map(|(name, value)| (name.to_string(), value))
            .collect();
        let defaults = self
            .defaults
            .lock()
            .map(|defaults| defaults.clone())
            .unwrap_or_default();
        // The Thread's own effort, which its launch arguments may have
        // made, else the operator's default for the provider, else
        // nothing — the provider's own.
        let own_effort = request.effort.map(|effort| effort.to_string());
        let default_effort = || defaults.effort_for(request.provider);
        // The newest installed copy of the CLI, wherever it is — not
        // whichever a bare name happens to hit on this launch's PATH.
        let program = crate::providers::discover::program(request.provider);
        let api_tools = request
            .thread
            .zip(self.api_tools.as_ref())
            .map(|(thread, tools)| tools.for_thread(thread, request.owner, defaults.linked_machines));
        // A Coordinator's briefing, then what the agent is told of its
        // tools, as T3 Code tells its agents.
        let briefing = match request.owner {
            Some(ferrite_core::ThreadOwner::Factory(project)) => Some(crate::factory::briefing(*project)),
            _ => None,
        };
        let told: Vec<String> = briefing
            .clone()
            .into_iter()
            .chain(api_tools.as_ref().map(crate::api::tools::ThreadTools::instructions))
            .collect();
        let instructions = (!told.is_empty()).then(|| told.join("\n\n"));
        Ok(match request.provider {
            Provider::Claude => {
                let endpoint = served.is_some();
                let (backing, model) = self.backing(served, request.model, &request.account)?;
                SessionConfig::Claude(ClaudeConfig {
                    backing,
                    program: program.clone(),
                    cwd,
                    model,
                    effort: own_effort.or_else(default_effort),
                    name,
                    permission_mode: {
                        let own = request.permission_mode.map(str::to_string);
                        match request.cap {
                            Some(cap) => Some(cap.hold_claude(own)),
                            None => own.or(defaults.claude_permission_mode),
                        }
                    },
                    // A suggestion is one more whole-context turn, on a
                    // server that may have one slot.
                    prompt_suggestions: defaults.placeholder_suggestions && !endpoint,
                    resume,
                    resume_at: request.resume_at.and_then(|point| point.at.clone()),
                    resume_drops: request.resume_at.and_then(|point| point.drops.clone()),
                    fork: request.resume_at.is_some_and(|point| point.fork),
                    additional_directories,
                    visuals: self.visuals(defaults.visuals),
                    browser: request
                        .thread
                        .zip(self.browser.as_ref())
                        .map(|(thread, browser)| browser.for_thread(thread)),
                    api_tools,
                    // A thread-less subagent's replies go to the agent that
                    // started it, and a delegated Thread's to its delegator.
                    operator_reads: request.thread.is_some() && request.delegated_from.is_none(),
                    instructions,
                    env,
                    args,
                    ..ClaudeConfig::default()
                }, self.places.clone())
            }
            Provider::Codex => {
                // Written for Codex's terminal UI (ADR 0030).
                let launch = crate::providers::codex_launch::from_tui_args(&args);
                let own = request
                    .permission_mode
                    .map(str::to_string)
                    .or(launch.approval_policy);
                let sandbox = launch.sandbox.or(defaults.codex_sandbox.clone());
                let (approval_policy, sandbox) = match request.cap {
                    Some(cap) => cap.hold_codex(own, sandbox),
                    None => (
                        own.or(defaults.codex_approval_policy.clone())
                            .unwrap_or_else(|| "on-request".into()),
                        sandbox,
                    ),
                };
                SessionConfig::Codex(CodexConfig {
                    program: program.clone(),
                    cwd,
                    model,
                    effort: own_effort.or_else(default_effort),
                    approval_policy: Some(approval_policy),
                    sandbox,
                    resume,
                    additional_directories,
                    visuals: self.visuals(defaults.visuals),
                    browser: request
                        .thread
                        .zip(self.browser.as_ref())
                        .map(|(thread, browser)| browser.for_thread(thread)),
                    api_tools,
                    instructions,
                    env,
                    args: launch.args,
                    ..CodexConfig::default()
                })
            }
            Provider::Grok | Provider::Gemini => {
                let provider = request.provider;
                let (default_mode, hold): (_, fn(_, _) -> _) = if provider == Provider::Grok {
                    (defaults.grok_permission_mode.clone(), RuntimeMode::hold_grok)
                } else {
                    (defaults.gemini_permission_mode.clone(), RuntimeMode::hold_gemini)
                };
                let own = request.permission_mode.map(str::to_string);
                let permission_mode = match request.cap {
                    Some(cap) => Some(hold(cap, own)),
                    None => own.or(default_mode),
                };
                let mcp_server = request.thread.zip(self.api.as_deref()).and_then(|(thread, socket)| {
                    let tools = api_tools.as_ref()?;
                    let bin = std::env::current_exe().ok()?;
                    let mcp_env: Vec<(String, String)> =
                        crate::api::caller_environment(thread, Some(socket))
                            .into_iter()
                            .map(|(k, v)| (k.to_string(), v.to_string_lossy().into_owned()))
                            .collect();
                    Some(crate::providers::AcpMcpServer {
                        name: ferrite_core::visual::SERVER.to_string(),
                        command: bin.display().to_string(),
                        args: vec!["mcp".into()],
                        env: mcp_env,
                        offered_tools: tools
                            .definitions()
                            .into_iter()
                            .map(|def| def.name)
                            .collect(),
                    })
                });
                let acp_instructions = if mcp_server.is_some() {
                    instructions
                } else {
                    briefing
                };
                SessionConfig::Acp(AcpConfig {
                    program: program.clone(),
                    cwd,
                    model,
                    effort: own_effort.or_else(default_effort),
                    permission_mode,
                    resume,
                    additional_directories,
                    instructions: acp_instructions,
                    mcp_server,
                    env,
                    args,
                    ..AcpConfig::new(provider)
                })
            }
        })
    }
}

/// Resident memory per Session, read the way the panes24 spike reads it.
pub struct ProcessRss {
    requests: Sender<u32>,
    samples: Receiver<(u32, Option<u64>)>,
    cached: HashMap<u32, u64>,
    pending: HashSet<u32>,
}

impl Default for ProcessRss {
    fn default() -> Self {
        Self::with_sampler(rss_bytes)
    }
}

impl ProcessRss {
    fn with_sampler(sample: impl Fn(u32) -> Option<u64> + Send + 'static) -> Self {
        let (request_tx, request_rx) = mpsc::channel();
        let (sample_tx, sample_rx) = ferrite_core::doorbell::channel();
        std::thread::Builder::new()
            .name("ferrite-rss".into())
            .spawn(move || {
                while let Ok(pid) = request_rx.recv() {
                    if sample_tx.send((pid, sample(pid))).is_err() {
                        break;
                    }
                }
            })
            .expect("RSS sampler thread starts");
        Self {
            requests: request_tx,
            samples: sample_rx,
            cached: HashMap::new(),
            pending: HashSet::new(),
        }
    }
}

impl RssSampler for ProcessRss {
    fn sample(&mut self, _thread: ThreadId, pid: Option<u32>) -> Option<u64> {
        while let Ok((pid, rss)) = self.samples.try_recv() {
            self.pending.remove(&pid);
            if let Some(rss) = rss {
                self.cached.insert(pid, rss);
            }
        }
        let pid = pid?;
        if self.pending.insert(pid) && self.requests.send(pid).is_err() {
            self.pending.remove(&pid);
        }
        self.cached.get(&pid).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::settings::Settings;
    use std::collections::BTreeMap;
    use std::path::Path;

    /// A Worker's and a Coordinator's Session are bound to their Factory
    /// tools; an ordinary Thread's is offered the PR watch, and the
    /// Delegate tools while Linked machines is on.
    #[test]
    fn an_owned_threads_session_gets_its_factory_tools() {
        let (heard, _hear) = mpsc::channel();
        let served = Spawn {
            api_tools: Some(crate::api::tools::Tools::new(heard)),
            ..Spawn::new(Arc::default(), None)
        };
        let worker = ferrite_core::ThreadOwner::Task("t-1".into());
        let request = |provider, owner| SpawnRequest {
            thread: Some(ThreadId::new(12)),
            provider,
            account: ferrite_core::account::Account::Cli,
            model: None,
            effort: None,
            resume: None,
            resume_at: None,
            permission_mode: None,
            name: None,
            cwd: None,
            additional_directories: Vec::new(),
            launch: Default::default(),
            owner,
            cap: None,
            delegated_from: None,
        };
        let SessionConfig::Claude(claude, _) = served.config(request(Provider::Claude, Some(&worker))).unwrap()
        else {
            panic!("a Claude config");
        };
        assert!(claude
            .api_tools
            .is_some_and(|tools| tools.offers("report_outcome")));
        let SessionConfig::Codex(codex) = served.config(request(Provider::Codex, Some(&worker))).unwrap()
        else {
            panic!("a Codex config");
        };
        assert!(codex.api_tools.is_some());
        let SessionConfig::Claude(ordinary, _) = served.config(request(Provider::Claude, None)).unwrap() else {
            panic!("a Claude config");
        };
        let told = ordinary.instructions.expect("told of its PR tools");
        assert!(told.starts_with("<pull_request_linking>"), "{told}");
        assert!(!told.contains("delegate_task"), "{told}");
        let ordinary = ordinary.api_tools.expect("every Thread watches PRs");
        assert!(ordinary.offers("watch_pull_request"));
        assert!(ordinary.offers("spawn_subagent"));
        assert!(ordinary.offers("subagent_status"));
        assert!(ordinary.offers("subagent_stop"));
        assert!(ordinary.offers("spawn_thread"));
        assert!(!ordinary.offers("report_outcome"));
        assert!(!ordinary.offers("delegate_task"), "Linked machines is off");

        let served_with_api = Spawn {
            api: Some(PathBuf::from("/store/api.sock")),
            api_tools: Some(crate::api::tools::Tools::new(mpsc::channel().0)),
            ..Spawn::new(Arc::default(), None)
        };
        let SessionConfig::Acp(acp) = served_with_api.config(request(Provider::Gemini, None)).unwrap() else {
            panic!("an ACP config");
        };
        let mcp = acp.mcp_server.expect("ACP gets Ferrite MCP server");
        assert_eq!(mcp.args, ["mcp"]);
        assert!(mcp.offered_tools.iter().any(|t| t == "spawn_subagent"));
        assert!(mcp.offered_tools.iter().any(|t| t == "spawn_thread"));
        assert!(acp
            .instructions
            .as_deref()
            .is_some_and(|i| i.contains("spawn_subagent") && i.contains("spawn_thread")));

        let mut ephemeral = request(Provider::Gemini, None);
        ephemeral.thread = None;
        let SessionConfig::Acp(hosted) = served_with_api.config(ephemeral).unwrap() else {
            panic!("an ACP config");
        };
        assert!(hosted.mcp_server.is_none());
        assert!(hosted.env.is_empty());

        // Turned on, a Session started after offers the Delegate tools,
        // and is told of them and of the linked machines.
        served.defaults.lock().unwrap().linked_machines = true;
        let SessionConfig::Codex(linked) = served.config(request(Provider::Codex, None)).unwrap() else {
            panic!("a Codex config");
        };
        let told = linked.instructions.expect("told of its tools");
        assert!(told.contains("## Ferrite orchestration") && told.contains("`machine_list`"));
        let linked = linked.api_tools.unwrap();
        assert!(linked.offers("delegate_task") && linked.offers("machine_list"));
        assert!(linked.offers("project_list"));
    }

    /// A Coordinator's Session is told its briefing as its own
    /// instructions, so the operator's words are all its transcript shows
    /// as theirs; a Worker's and an ordinary Thread's are told none.
    #[test]
    fn a_coordinators_session_carries_its_briefing_as_instructions() {
        let served = Spawn::new(Arc::default(), None);
        let coordinator = ferrite_core::ThreadOwner::Factory(serde_json::from_value(3.into()).unwrap());
        let worker = ferrite_core::ThreadOwner::Task("t-1".into());
        let request = |provider, owner| SpawnRequest {
            thread: Some(ThreadId::new(12)),
            provider,
            account: ferrite_core::account::Account::Cli,
            model: None,
            effort: None,
            resume: None,
            resume_at: None,
            permission_mode: None,
            name: None,
            cwd: None,
            additional_directories: Vec::new(),
            launch: Default::default(),
            owner,
            cap: None,
            delegated_from: None,
        };
        let SessionConfig::Claude(claude, _) =
            served.config(request(Provider::Claude, Some(&coordinator))).unwrap()
        else {
            panic!("a Claude config");
        };
        let SessionConfig::Codex(codex) =
            served.config(request(Provider::Codex, Some(&coordinator))).unwrap()
        else {
            panic!("a Codex config");
        };
        for instructions in [claude.instructions, codex.instructions] {
            let told = instructions.expect("a Coordinator is briefed");
            assert!(told.contains("You are the Coordinator"), "{told}");
            assert!(told.contains("`proposal_raise`"), "{told}");
        }
        for owner in [Some(&worker), None] {
            let SessionConfig::Claude(claude, _) = served.config(request(Provider::Claude, owner)).unwrap()
            else {
                panic!("a Claude config");
            };
            assert_eq!(claude.instructions, None);
        }
    }

    /// Only a Session whose replies an operator reads is offered
    /// `next_steps`: an ordinary Thread's and a Worker's, not a thread-less
    /// subagent's, nor a Thread's that another machine delegated.
    #[test]
    fn only_a_session_an_operator_reads_is_offered_next_steps() {
        let served = Spawn::new(Arc::default(), None);
        let worker = ferrite_core::ThreadOwner::Task("t-1".into());
        let delegator = ferrite_core::DelegatedFrom {
            server: ferrite_core::server::ServerId::new("s-mac"),
            label: "mac".into(),
            thread: ThreadId::new(3),
            title: "Release checklist".into(),
            account: None,
        };
        let reads = |thread, owner, delegated_from| {
            let request = SpawnRequest {
                thread,
                provider: Provider::Claude,
                account: ferrite_core::account::Account::Cli,
                model: None,
                effort: None,
                resume: None,
                resume_at: None,
                permission_mode: None,
                name: None,
                cwd: None,
                additional_directories: Vec::new(),
                launch: Default::default(),
                owner,
                cap: None,
                delegated_from,
            };
            match served.config(request).unwrap() {
                SessionConfig::Claude(config, _) => config.operator_reads,
                SessionConfig::Codex(_) | SessionConfig::Acp(_) => unreachable!(),
            }
        };
        let thread = Some(ThreadId::new(12));
        assert!(reads(thread, None, None), "an ordinary Thread");
        assert!(reads(thread, Some(&worker), None), "a Worker");
        assert!(!reads(None, None, None), "a thread-less subagent");
        assert!(!reads(thread, None, Some(&delegator)), "a delegated Thread");
    }

    /// The Engine compares a Project's directories with the cwd as they are
    /// spelled. A cwd reached through a link, as all of `/tmp` is on a Mac,
    /// still leaves out the directory it is in.
    #[test]
    fn a_session_in_a_linked_folder_is_not_given_that_folder_again() {
        let dir = std::env::temp_dir().join(format!("ferrite-linked-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (primary, extra, linked) = (dir.join("primary"), dir.join("extra"), dir.join("linked"));
        std::fs::create_dir_all(&primary).unwrap();
        std::fs::create_dir_all(&extra).unwrap();
        link(&primary, &linked);
        let kept = |path: &Path| dunce::canonicalize(path).unwrap();
        for provider in [Provider::Claude, Provider::Codex, Provider::Gemini] {
            let mut config = Spawn::new(Arc::default(), None)
                .config(SpawnRequest {
                    thread: None,
                    provider,
                    account: ferrite_core::account::Account::Cli,
                    model: None,
                    effort: None,
                    resume: None,
                    resume_at: None,
                    permission_mode: None,
                    name: None,
                    cwd: Some(&linked),
                    additional_directories: vec![kept(&primary), kept(&extra)],
                    launch: Default::default(),
                    owner: None,
                    cap: None,
                    delegated_from: None,
                })
                .unwrap();
            config.leave_out_cwd();
            let directories = match config {
                SessionConfig::Claude(config, _) => config.additional_directories,
                SessionConfig::Codex(config) => config.additional_directories,
                SessionConfig::Acp(config) => config.additional_directories,
            };
            assert_eq!(directories, [kept(&extra)], "{provider}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A folder link at `at`: a junction on Windows, which needs no
    /// privilege.
    fn link(target: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, at).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(target).output().unwrap();
            assert!(made.status.success(), "mklink /J: {made:?}");
        }
    }

    /// Every agent knows its own Thread; one the Server runs also knows
    /// how to reach the API, and with which binary (ADR 0027).
    #[test]
    fn every_agent_is_told_its_thread_and_where_the_api_listens() {
        let request = |provider| SpawnRequest {
            thread: Some(ThreadId::new(12)),
            provider,
            account: ferrite_core::account::Account::Cli,
            model: None,
            effort: None,
            resume: None,
            resume_at: None,
            permission_mode: None,
            name: None,
            cwd: None,
            additional_directories: Vec::new(),
            launch: Default::default(),
            owner: None,
            cap: None,
            delegated_from: None,
        };
        let served = Spawn {
            api: Some(PathBuf::from("/store/api.sock")),
            ..Spawn::new(Arc::default(), None)
        };
        let SessionConfig::Codex(codex) = served.config(request(Provider::Codex)).unwrap() else {
            panic!("a Codex request makes a Codex config");
        };
        let names: Vec<&str> = codex.env.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            ["FERRITE_THREAD_ID", "FERRITE_SOCKET", "FERRITE_BIN"]
        );
        assert_eq!(codex.env[0].1, "12");
        assert_eq!(codex.env[1].1, "/store/api.sock");

        let alone = Spawn::new(Arc::default(), None);
        let SessionConfig::Claude(claude, _) = alone.config(request(Provider::Claude)).unwrap() else {
            panic!("a Claude request makes a Claude config");
        };
        assert_eq!(claude.env, [("FERRITE_THREAD_ID".to_string(), "12".into())]);
    }

    /// A capped Thread's every Session starts within its cap, however
    /// broad the machine's defaults or the mode its last agent ran in; an
    /// uncapped one is left to them.
    #[test]
    fn a_capped_session_starts_within_its_cap() {
        use ferrite_core::runtime_mode::RuntimeMode;
        let defaults = Arc::new(Mutex::new(SessionDefaults {
            claude_permission_mode: Some("bypassPermissions".into()),
            codex_approval_policy: Some("never".into()),
            codex_sandbox: Some("danger-full-access".into()),
            ..SessionDefaults::default()
        }));
        let spawn = Spawn::new(defaults, None);
        let request = |provider, permission_mode, cap| SpawnRequest {
            thread: Some(ThreadId::new(12)),
            provider,
            account: ferrite_core::account::Account::Cli,
            model: None,
            effort: None,
            resume: None,
            resume_at: None,
            permission_mode,
            name: None,
            cwd: None,
            additional_directories: Vec::new(),
            launch: Default::default(),
            owner: None,
            cap,
            delegated_from: None,
        };
        let claude = |permission_mode, cap| match spawn.config(request(
            Provider::Claude,
            permission_mode,
            cap,
        )).unwrap() {
            SessionConfig::Claude(config, _) => config.permission_mode,
            SessionConfig::Codex(_) | SessionConfig::Acp(_) => unreachable!(),
        };
        let codex = |cap| match spawn.config(request(Provider::Codex, None, cap)).unwrap() {
            SessionConfig::Codex(config) => (config.approval_policy, config.sandbox),
            SessionConfig::Claude(_, _) | SessionConfig::Acp(_) => unreachable!(),
        };
        let approval = Some(RuntimeMode::ApprovalRequired);
        assert_eq!(claude(None, approval).as_deref(), Some("default"));
        assert_eq!(
            claude(Some("acceptEdits"), approval).as_deref(),
            Some("default"),
            "a mode widened in an earlier Session"
        );
        assert_eq!(
            claude(Some("plan"), Some(RuntimeMode::FullAccess)).as_deref(),
            Some("plan")
        );
        assert_eq!(claude(None, None).as_deref(), Some("bypassPermissions"));
        let words = |policy: &str, sandbox: &str| (Some(policy.into()), Some(sandbox.into()));
        assert_eq!(codex(approval), words("untrusted", "read-only"));
        assert_eq!(
            codex(Some(RuntimeMode::Auto)),
            words("never", "workspace-write")
        );
        assert_eq!(codex(None), words("never", "danger-full-access"));
    }

    /// The mode `spawn` starts a `provider` Session in, given its own
    /// `permission_mode` and `cap`: Codex's approval policy and sandbox,
    /// another provider's permission mode.
    fn start_mode(
        spawn: &Spawn,
        provider: Provider,
        permission_mode: Option<&str>,
        cap: Option<RuntimeMode>,
    ) -> (Option<String>, Option<String>) {
        let request = SpawnRequest {
            thread: Some(ThreadId::new(12)),
            provider,
            account: ferrite_core::account::Account::Cli,
            model: None,
            effort: None,
            resume: None,
            resume_at: None,
            permission_mode,
            name: None,
            cwd: None,
            additional_directories: Vec::new(),
            launch: Default::default(),
            owner: None,
            cap,
            delegated_from: None,
        };
        match spawn.config(request).unwrap() {
            SessionConfig::Claude(config, _) => (config.permission_mode, None),
            SessionConfig::Codex(config) => (config.approval_policy, config.sandbox),
            SessionConfig::Acp(config) => (config.permission_mode, None),
        }
    }

    /// A child starts in the mode its parent is in: a capped Session with
    /// no mode of its own starts at its cap, in its provider's own word,
    /// however narrow this machine's defaults. A mode of its own is held
    /// under the cap, and an uncapped Session starts at the defaults.
    #[test]
    fn a_capped_session_with_no_mode_of_its_own_starts_at_its_cap() {
        let asks = Spawn::new(
            Arc::new(Mutex::new(SessionDefaults {
                claude_permission_mode: Some("default".into()),
                codex_approval_policy: Some("untrusted".into()),
                codex_sandbox: Some("read-only".into()),
                grok_permission_mode: Some("default".into()),
                gemini_permission_mode: Some("default".into()),
                ..SessionDefaults::default()
            })),
            None,
        );
        let word = |word: &str| Some(word.to_string());
        let providers = [Provider::Claude, Provider::Codex, Provider::Grok, Provider::Gemini];
        let at_full_access: Vec<_> = providers
            .iter()
            .map(|provider| start_mode(&asks, *provider, None, Some(RuntimeMode::FullAccess)))
            .collect();
        assert_eq!(
            at_full_access,
            [
                (word("bypassPermissions"), None),
                (word("never"), word("danger-full-access")),
                (word("bypassPermissions"), None),
                (word("dangerously-skip-permissions"), None),
            ]
        );
        assert_eq!(
            start_mode(&asks, Provider::Gemini, None, Some(RuntimeMode::Auto)),
            (word("auto"), None)
        );
        assert_eq!(
            start_mode(&asks, Provider::Claude, Some("acceptEdits"), Some(RuntimeMode::FullAccess)),
            (word("acceptEdits"), None),
            "its own mode, within the cap"
        );
        assert_eq!(
            start_mode(&asks, Provider::Claude, Some("bypassPermissions"), Some(RuntimeMode::Auto)),
            (word("auto"), None),
            "its own mode, past the cap"
        );
        let uncapped: Vec<_> = providers
            .iter()
            .map(|provider| start_mode(&asks, *provider, None, None))
            .collect();
        assert_eq!(
            uncapped,
            [
                (word("default"), None),
                (word("untrusted"), word("read-only")),
                (word("default"), None),
                (word("default"), None),
            ]
        );
    }

    /// The spawner's default effort is each provider's in Settings as they
    /// are when it is asked, not when it was made.
    #[test]
    fn the_default_effort_reads_current_settings() {
        let defaults = Arc::new(Mutex::new(SessionDefaults {
            claude_effort: Some("high".into()),
            codex_effort: Some("low".into()),
            ..Default::default()
        }));
        let spawn = Spawn::new(defaults.clone(), None);
        assert_eq!(
            spawn.default_effort(Provider::Claude).as_deref(),
            Some("high")
        );
        assert_eq!(
            spawn.default_effort(Provider::Codex).as_deref(),
            Some("low")
        );
        *defaults.lock().unwrap() = SessionDefaults::default();
        assert_eq!(spawn.default_effort(Provider::Claude), None);
    }

    /// The Thread's effort wins; the Settings default fills in only when
    /// the Thread chose none; and each provider reads its own.
    #[test]
    fn the_settings_effort_is_the_default_when_the_thread_chose_none() {
        let mut settings = Settings::default();
        settings.claude_effort = Some("high".into());
        let defaults = SessionDefaults::from_settings(&settings);
        assert_eq!(
            defaults.effort_for(Provider::Claude).as_deref(),
            Some("high")
        );
        assert_eq!(defaults.effort_for(Provider::Codex), None);
        assert_eq!(
            Some("max".to_string()).or_else(|| defaults.effort_for(Provider::Claude)),
            Some("max".into())
        );
        assert_eq!(
            None.or_else(|| defaults.effort_for(Provider::Claude)),
            Some("high".into())
        );
    }

    /// Runs against whichever process table this platform has — `ps` here,
    /// `tasklist` when the suite runs on Windows.
    #[test]
    fn the_rss_sampler_reads_this_very_process() {
        let rss = rss_bytes(std::process::id()).expect("own pid must sample");
        assert!(rss > 1024 * 1024, "resident bytes were {rss}");
    }

    #[test]
    fn the_watchdog_never_waits_for_process_measurement() {
        use std::time::{Duration, Instant};

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut sampler = ProcessRss::with_sampler(move |_| {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            Some(42)
        });

        let before = Instant::now();
        assert_eq!(sampler.sample(ThreadId::new(1), Some(7)), None);
        assert!(before.elapsed() < Duration::from_millis(50));
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        release_tx.send(()).unwrap();

        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if sampler.sample(ThreadId::new(1), Some(7)) == Some(42) {
                return;
            }
            std::thread::yield_now();
        }
        panic!("background sample was not adopted");
    }

    /// What a machine holds, standing in for its Server's keep: the
    /// subscription `work` and the Endpoint `gpu`, at `gpu_address`.
    struct Holds {
        gpu_address: &'static str,
        gpu_context: Option<u32>,
    }

    impl Default for Holds {
        fn default() -> Self {
            Self {
                gpu_address: "http://100.64.0.7:8080",
                gpu_context: Some(65_536),
            }
        }
    }

    impl Credentials for Holds {
        fn backing(&self, id: &ferrite_core::account::AccountId) -> Result<Backing, String> {
            match id.as_str() {
                "work" => Ok(Backing::Token(ferrite_core::protocol::Withheld::new("not-a-real-token"))),
                "gpu" => Ok(Backing::Endpoint {
                    name: ferrite_core::endpoint::EndpointName::parse("gpu").unwrap(),
                    address: ferrite_core::endpoint::Address::parse(self.gpu_address).unwrap(),
                    key: ferrite_core::protocol::Withheld::new("not-a-real-key"),
                    context: self.gpu_context,
                }),
                other => Err(format!("The Claude account {other} is not on box.")),
            }
        }
    }

    fn holding(holds: Holds) -> Spawn {
        Spawn {
            credentials: Some(Arc::new(holds)),
            ..Spawn::new(
                Arc::new(Mutex::new(SessionDefaults {
                    claude_effort: Some("high".into()),
                    placeholder_suggestions: true,
                    ..Default::default()
                })),
                None,
            )
        }
    }

    fn start<'a>(provider: Provider, model: Option<&'a str>, account: ferrite_core::account::Account) -> SpawnRequest<'a> {
        SpawnRequest {
            thread: Some(ThreadId::new(12)),
            provider,
            account,
            model,
            effort: None,
            resume: None,
            resume_at: None,
            permission_mode: None,
            name: None,
            cwd: None,
            additional_directories: Vec::new(),
            launch: Default::default(),
            owner: None,
            cap: None,
            delegated_from: None,
        }
    }

    fn held(id: &str) -> ferrite_core::account::Account {
        ferrite_core::account::Account::Held(ferrite_core::account::AccountId::new(id))
    }

    /// What decides a Claude CLI's credential and server, beside every
    /// `ANTHROPIC_` variable.
    const CREDENTIAL: [&str; 6] = [
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
        "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
    ];

    /// The credential environment a start's CLI gets, as its command sets
    /// or takes it away, and its arguments.
    fn launched(spawn: &Spawn, request: SpawnRequest) -> Result<(BTreeMap<String, Option<String>>, Vec<String>), String> {
        let SessionConfig::Claude(config, _) = spawn.config(request).map_err(|error| error.to_string())? else {
            unreachable!("a Claude start");
        };
        let command = crate::providers::claude_command(&config.program, &config);
        let env = command
            .get_envs()
            .map(|(name, value)| (name.to_string_lossy().into_owned(), value.map(|v| v.to_string_lossy().into_owned())))
            .filter(|(name, _)| name.starts_with("ANTHROPIC_") || CREDENTIAL.contains(&name.as_str()))
            .collect();
        let args = command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
        Ok((env, args))
    }

    fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter().position(|arg| arg == flag).map(|at| args[at + 1].as_str())
    }

    /// Each backing's CLI gets exactly its own credential environment: the
    /// CLI's sign-in none, a subscription its token and nothing above it,
    /// an Endpoint its address, its key, its id for every alias and its
    /// context, with no token of Claude's; and a served model is told its
    /// bare id, with no suggestions.
    #[test]
    fn each_backing_starts_the_cli_on_exactly_its_own_environment() {
        let spawn = holding(Holds::default());
        let (env, args) = launched(&spawn, start(Provider::Claude, Some("sonnet"), ferrite_core::account::Account::Cli)).unwrap();
        assert_eq!(env, BTreeMap::new(), "the CLI's sign-in changes nothing");
        assert_eq!(after(&args, "--model"), Some("sonnet"));

        let removed = |names: &[&str]| names.iter().map(|name| ((*name).to_owned(), None)).collect::<Vec<_>>();
        let set = |pairs: &[(&str, &str)]| pairs.iter().map(|(name, value)| ((*name).to_owned(), Some((*value).to_owned()))).collect::<Vec<_>>();
        let (env, args) = launched(&spawn, start(Provider::Claude, Some("sonnet"), held("work"))).unwrap();
        let token: BTreeMap<_, _> = removed(&[
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
        ])
        .into_iter()
        .chain(set(&[("CLAUDE_CODE_OAUTH_TOKEN", "not-a-real-token")]))
        .collect();
        assert_eq!(env, token);
        assert_eq!(after(&args, "--model"), Some("sonnet"));

        let (env, args) = launched(&spawn, start(Provider::Claude, Some("@gpu/Qwen4-35B-A3B"), held("gpu"))).unwrap();
        let endpoint: BTreeMap<_, _> = removed(&[
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_OAUTH_TOKEN",
        ])
        .into_iter()
        .chain(set(&[
            ("ANTHROPIC_BASE_URL", "http://100.64.0.7:8080"),
            ("ANTHROPIC_AUTH_TOKEN", "not-a-real-key"),
            ("ANTHROPIC_DEFAULT_OPUS_MODEL", "Qwen4-35B-A3B"),
            ("ANTHROPIC_DEFAULT_SONNET_MODEL", "Qwen4-35B-A3B"),
            ("ANTHROPIC_DEFAULT_HAIKU_MODEL", "Qwen4-35B-A3B"),
            ("ANTHROPIC_DEFAULT_FABLE_MODEL", "Qwen4-35B-A3B"),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
            ("CLAUDE_CODE_MAX_CONTEXT_TOKENS", "65536"),
        ]))
        .collect();
        assert_eq!(env, endpoint);
        assert_eq!(after(&args, "--model"), Some("Qwen4-35B-A3B"));
        assert_eq!(after(&args, "--prompt-suggestions"), Some("false"));

        let unsized_window = holding(Holds {
            gpu_context: None,
            ..Holds::default()
        });
        let (env, _) = launched(&unsized_window, start(Provider::Claude, Some("@gpu/Qwen4-35B-A3B"), held("gpu"))).unwrap();
        assert_eq!(env.get("CLAUDE_CODE_MAX_CONTEXT_TOKENS"), Some(&None), "an inherited window is taken away");
    }

    /// A Session on an Endpoint takes its effort as one on a Claude model
    /// does: the Thread's own, else the operator's default, else none, and
    /// the CLI then sends its own.
    #[test]
    fn a_served_model_takes_its_effort_as_any_claude_model_does() {
        let efforts = |args: &[String]| args.iter().filter(|arg| arg.starts_with("--effort")).cloned().collect::<Vec<_>>();
        for model in ["@gpu/Qwen4-35B-A3B", "sonnet"] {
            let account = if model.starts_with('@') { held("gpu") } else { held("work") };
            let spawn = holding(Holds::default());
            let chosen = SpawnRequest {
                effort: Some("max"),
                ..start(Provider::Claude, Some(model), account.clone())
            };
            let (_, args) = launched(&spawn, chosen).unwrap();
            assert_eq!(efforts(&args), ["--effort=max"], "{model}: the Thread's own");
            let (_, args) = launched(&spawn, start(Provider::Claude, Some(model), account.clone())).unwrap();
            assert_eq!(efforts(&args), ["--effort=high"], "{model}: the operator's default");
            spawn.defaults.lock().unwrap().claude_effort = None;
            let (_, args) = launched(&spawn, start(Provider::Claude, Some(model), account)).unwrap();
            assert_eq!(efforts(&args), Vec::<String>::new(), "{model}: none chosen, none passed");
        }
    }

    /// No start runs a served model on anything but its own Endpoint, nor a
    /// plain model on an Endpoint, nor a served model on another provider:
    /// each is refused in words, and none falls back.
    #[test]
    fn a_model_and_its_credential_never_disagree() {
        let spawn = holding(Holds::default());
        let refusal = |provider, model, account| match spawn.config(start(provider, Some(model), account)) {
            Ok(_) => panic!("{model} started"),
            Err(error) => error.to_string(),
        };
        let cli = ferrite_core::account::Account::Cli;
        for (provider, model, account, said) in [
            (Provider::Claude, "@gpu/qwen4", cli.clone(), "runs on that server alone"),
            (Provider::Claude, "@gpu/qwen4", held("work"), "runs on that server alone"),
            (Provider::Claude, "@box/qwen4", held("box"), "box is not on box"),
            (Provider::Claude, "sonnet", held("gpu"), "gpu is a self-hosted server: pick one of its models"),
            (Provider::Claude, "@gpu", held("gpu"), "names no model"),
            (Provider::Codex, "@gpu/qwen4", cli.clone(), "runs on Claude, not on Codex"),
            (Provider::Gemini, "@gpu/qwen4", cli.clone(), "runs on Claude, not on Gemini"),
        ] {
            let refused = refusal(provider, model, account);
            assert!(refused.contains(said), "{model}: {refused}");
        }
        let work_as_gpu = Spawn {
            credentials: Some(Arc::new(Swapped)),
            ..Spawn::new(Arc::default(), None)
        };
        let refused = work_as_gpu.config(start(Provider::Claude, Some("@gpu/qwen4"), held("gpu"))).err().unwrap().to_string();
        assert!(refused.contains("is a Claude subscription, not a self-hosted server"), "{refused}");
        let alone = Spawn::new(Arc::default(), None);
        let lacking = alone.config(start(Provider::Claude, Some("@gpu/qwen4"), held("gpu")));
        assert!(lacking.is_err_and(|error| error.to_string().contains("gpu")));
    }

    /// A machine whose `gpu` is a subscription's token.
    struct Swapped;

    impl Credentials for Swapped {
        fn backing(&self, _: &ferrite_core::account::AccountId) -> Result<Backing, String> {
            Ok(Backing::Token(ferrite_core::protocol::Withheld::new("not-a-real-token")))
        }
    }

    /// A Session on an Endpoint that does not answer, or no longer serves
    /// its model, is refused before its CLI runs, by name, in seconds.
    #[test]
    fn a_session_on_an_endpoint_asks_it_first() {
        let closed = crate::providers::endpoint::testing::closed();
        let (elsewhere, _) = crate::providers::endpoint::testing::stub(200, r#"{"data":[{"id":"llama"}]}"#);
        for (address, said) in [(closed, "did not answer"), (elsewhere, "no longer serves qwen4: it serves llama")] {
            let address: &'static str = Box::leak(address.as_str().to_owned().into_boxed_str());
            let spawn = holding(Holds {
                gpu_address: address,
                ..Holds::default()
            });
            let Ok(SessionConfig::Claude(mut config, _)) = spawn.config(start(Provider::Claude, Some("@gpu/qwen4"), held("gpu"))) else {
                panic!("a Claude start");
            };
            config.program = "no-such-claude-cli".into();
            let began = std::time::Instant::now();
            let refused = SessionConfig::Claude(config, None).spawn(&Starting::default()).err().unwrap().to_string();
            assert!(began.elapsed() < std::time::Duration::from_secs(4), "{refused}");
            assert!(refused.contains(said) && refused.contains(address), "{refused}");
        }
    }

    /// Places that hand out a place at `at`, or refuse, and count what is
    /// given back.
    struct Lined {
        at: Result<Address, String>,
        /// The computer the place's connections are carried through.
        through: Option<&'static str>,
        given_back: Arc<std::sync::atomic::AtomicUsize>,
    }

    struct Seat(Address, Option<&'static str>, Arc<std::sync::atomic::AtomicUsize>);

    impl Place for Seat {
        fn address(&self) -> &Address {
            &self.0
        }
        fn wanted(&self) -> bool {
            false
        }
        fn through(&self) -> Option<&str> {
            self.1
        }
    }

    impl Drop for Seat {
        fn drop(&mut self) {
            self.2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl Places for Lined {
        fn take(&self, _: &EndpointName, _: &Address, starting: &Starting) -> Result<Box<dyn Place>, String> {
            starting.wait(Some(ferrite_core::protocol::WireWait::Waking));
            let at = self.at.clone()?;
            Ok(Box::new(Seat(at, self.through, Arc::clone(&self.given_back))))
        }
    }

    /// A served model's Session takes its place first, and is asked
    /// whether it serves the model at the place's address, where its CLI
    /// is pointed; a start that fails gives the place back. A place
    /// refused refuses the start in its words, nothing asked.
    #[test]
    fn a_session_on_an_endpoint_takes_its_place_first() {
        let (carried, heard) = crate::providers::endpoint::testing::stub(200, r#"{"data":[{"id":"qwen4"}]}"#);
        let closed = crate::providers::endpoint::testing::closed();
        let address: &'static str = Box::leak(closed.as_str().to_owned().into_boxed_str());
        let given_back = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for (at, said) in [
            (Ok(carried), "no-such-claude-cli"),
            (Err("gpu did not start on pc: `qwen4 start` ended with 1. Nothing ran.".to_owned()), "ended with 1"),
        ] {
            let mut spawn = holding(Holds {
                gpu_address: address,
                ..Holds::default()
            });
            spawn.places = Some(Arc::new(Lined {
                at,
                through: None,
                given_back: Arc::clone(&given_back),
            }));
            let Ok(SessionConfig::Claude(mut config, places)) = spawn.config(start(Provider::Claude, Some("@gpu/qwen4"), held("gpu"))) else {
                panic!("a Claude start");
            };
            config.program = "no-such-claude-cli".into();
            let starting = Starting::default();
            let refused = SessionConfig::Claude(config, places).spawn(&starting).err().unwrap().to_string();
            assert!(refused.contains(said), "{refused}");
            if said == "no-such-claude-cli" {
                assert_eq!(starting.waiting(), None, "its wait ended with its place");
            }
        }
        assert!(heard.try_recv().unwrap().contains("GET /v1/models"), "asked at its place's address");
        assert_eq!(given_back.load(std::sync::atomic::Ordering::SeqCst), 1, "the place taken was given back");
    }

    /// A served model's CLI runs with the context window its server
    /// reports for it when the operator gave none, and with the
    /// operator's when given; with neither, with none.
    #[test]
    fn a_served_model_runs_with_the_operators_context_window_else_its_own() {
        let (server, _) = crate::providers::endpoint::testing::stub(200, r#"{"data":[{"id":"qwen4","context_length":131072},{"id":"coder"}]}"#);
        let address: &'static str = Box::leak(server.as_str().to_owned().into_boxed_str());
        let window = |typed: Option<u32>, model: &str| {
            let spawn = holding(Holds {
                gpu_address: address,
                gpu_context: typed,
            });
            let model = format!("@gpu/{model}");
            let Ok(SessionConfig::Claude(mut config, _)) = spawn.config(start(Provider::Claude, Some(&model), held("gpu"))) else {
                panic!("a Claude start");
            };
            served(&mut config, None, &Starting::default()).unwrap();
            let command = crate::providers::claude_command(&config.program, &config);
            let window = command.get_envs().find(|(name, _)| *name == "CLAUDE_CODE_MAX_CONTEXT_TOKENS");
            window.and_then(|(_, value)| value).map(|value| value.to_string_lossy().into_owned())
        };
        assert_eq!(window(None, "qwen4").as_deref(), Some("131072"), "the model's own");
        assert_eq!(window(Some(65_536), "qwen4").as_deref(), Some("65536"), "the operator's wins");
        assert_eq!(window(None, "coder"), None, "none reported, none given");
    }

    /// A served model asked through the computer that carries its
    /// connections, and not answering, is refused naming it and that
    /// computer, never the port it was carried to here.
    #[test]
    fn a_carried_refusal_names_the_home_not_the_port() {
        let typed: &'static str = "http://127.0.0.1:8080";
        let carried = crate::providers::endpoint::testing::closed();
        let mut spawn = holding(Holds {
            gpu_address: typed,
            ..Holds::default()
        });
        spawn.places = Some(Arc::new(Lined {
            at: Ok(carried.clone()),
            through: Some("josephpc"),
            given_back: Arc::default(),
        }));
        let Ok(SessionConfig::Claude(config, places)) = spawn.config(start(Provider::Claude, Some("@gpu/qwen4"), held("gpu"))) else {
            panic!("a Claude start");
        };
        let refused = SessionConfig::Claude(config, places).spawn(&Starting::default()).err().unwrap().to_string();
        assert!(refused.starts_with("gpu could not be reached through josephpc: "), "{refused}");
        assert!(refused.ends_with(". Nothing ran."), "{refused}");
        assert!(!refused.contains(carried.as_str()), "{refused}");
    }
}

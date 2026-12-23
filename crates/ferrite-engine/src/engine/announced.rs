//! What a Thread's agent last said of itself (ADR 0032): its command menu,
//! models, permission modes, controls and MCP servers. A Thread with no
//! Session offers these as its own, and keeps them beside its log, so a
//! Thread reopened by a later Server offers them too without starting an
//! agent to ask.

use std::path::PathBuf;

use crate::providers::Session;
use crate::store::{Documents, Store};
use ferrite_core::{
    ControlKind, McpServer, ModelInfo, PermissionModeChoice, SessionCommand, SessionEvent,
    ThreadId,
};

/// Every control a Session may offer, in the order the windows list them.
const CONTROLS: [ControlKind; 10] = [
    ControlKind::RefreshContext,
    ControlKind::RefreshMcp,
    ControlKind::ReconnectMcp,
    ControlKind::LoginMcp,
    ControlKind::ReloadMcp,
    ControlKind::StopTask,
    ControlKind::BackgroundTasks,
    ControlKind::SetPermissionMode,
    ControlKind::Rewind,
    ControlKind::RewindFiles,
];

#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Said {
    commands: Vec<SessionCommand>,
    models: Vec<ModelInfo>,
    permission_mode: Option<String>,
    permission_modes: Vec<PermissionModeChoice>,
    sandbox: Option<String>,
    controls: Vec<ControlKind>,
    mcp_servers: Vec<McpServer>,
}

pub(super) struct Announced {
    said: Said,
    path: PathBuf,
    documents: Documents,
}

impl Announced {
    /// Of a `thread` whose agent has said nothing yet.
    pub fn new(store: &Store, thread: ThreadId) -> Self {
        Self {
            said: Said::default(),
            path: store.dir().join(thread.to_string()).join("announced.json"),
            documents: store.documents().clone(),
        }
    }

    /// What was saved of `thread`. A missing or unreadable file is nothing
    /// said yet: the next Session says it again.
    pub fn open(store: &Store, thread: ThreadId) -> Self {
        let mut announced = Self::new(store, thread);
        let kept = announced.documents.read(&announced.path).ok().flatten();
        if let Some(said) = kept.and_then(|bytes| serde_json::from_slice(&bytes).ok()) {
            announced.said = said;
        }
        announced
    }

    pub fn commands(&self) -> &[SessionCommand] {
        &self.said.commands
    }

    pub fn models(&self) -> &[ModelInfo] {
        &self.said.models
    }

    pub fn permission_mode(&self) -> Option<&str> {
        self.said.permission_mode.as_deref()
    }

    /// The sandbox the last Session ran in, as its provider said. It is the
    /// label a Decision shows, never a setting a spawn reads.
    pub fn sandbox(&self) -> Option<&str> {
        self.said.sandbox.as_deref()
    }

    pub fn permission_modes(&self) -> &[PermissionModeChoice] {
        &self.said.permission_modes
    }

    pub fn controls(&self) -> &[ControlKind] {
        &self.said.controls
    }

    pub fn supports(&self, kind: ControlKind) -> bool {
        self.said.controls.contains(&kind)
    }

    pub fn mcp_servers(&self) -> &[McpServer] {
        &self.said.mcp_servers
    }

    /// Take what `event` says of the Session, if it says any of it.
    pub fn hear(&mut self, event: &SessionEvent) {
        let said = &mut self.said;
        let changed = match event {
            SessionEvent::Commands { commands } => replace(&mut said.commands, commands),
            SessionEvent::Models { models } => replace(&mut said.models, models),
            SessionEvent::PermissionMode { mode } => {
                replace(&mut said.permission_mode, &Some(mode.clone()))
            }
            SessionEvent::McpServers { servers } => replace(&mut said.mcp_servers, servers),
            _ => false,
        };
        if changed {
            self.save();
        }
    }

    /// Take what a ready Session offers without saying it: its permission
    /// modes, sandbox and controls. Answers whether that changed anything.
    pub fn ask(&mut self, session: &dyn Session) -> bool {
        let said = &mut self.said;
        let controls: Vec<ControlKind> = CONTROLS
            .into_iter()
            .filter(|kind| session.supports_control(*kind))
            .collect();
        let modes = replace(&mut said.permission_modes, &session.permission_modes());
        let sandbox = replace(&mut said.sandbox, &session.sandbox());
        let changed = replace(&mut said.controls, &controls) | modes | sandbox;
        if changed {
            self.save();
        }
        changed
    }

    /// Another Provider's agent said all this: none of it holds for the
    /// next one.
    pub fn forget(&mut self) {
        if self.said != Said::default() {
            self.said = Said::default();
            self.save();
        }
    }

    /// Has the Thread that goes on from this one say the same, once it is
    /// there.
    pub fn hand_on(&self) -> impl FnOnce(&Store, ThreadId) + Send + 'static {
        let said = self.said.clone();
        move |store, thread| Self { said, ..Self::new(store, thread) }.save()
    }

    fn save(&self) {
        self.documents.derive(self.path.clone(), &self.said);
    }
}

/// `to`, unless `field` already holds it: whether it changed.
fn replace<T: Clone + PartialEq>(field: &mut T, to: &T) -> bool {
    if field == to {
        return false;
    }
    field.clone_from(to);
    true
}

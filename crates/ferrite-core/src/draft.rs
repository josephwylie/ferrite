//! A draft's choices before its first send. Selection rules and their
//! resolution against the chosen Project live here; Pane focus/errors and
//! Thread creation do not.

use std::io;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::account::Account;
use crate::checkout::WorkspaceChoice;
use crate::models::efforts_for;
use crate::project::{Project, ProjectId};
use crate::provider::ProviderChoice;
use crate::{MachineKey, ModelInfo, ProjectKey};

/// The workspace choice within the selected Project: the checkout as it
/// stands, one of the repo's other branches checked out there, a fresh
/// branch, one of the repo's existing worktrees, or a fresh worktree. An
/// existing worktree carries the path git lists it at and the branch the
/// row and chip call it by; a new one has no path until bootstrap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DraftTarget {
    Main,
    Branch { name: String },
    NewBranch,
    Existing { branch: String, path: PathBuf },
    New,
}

/// The pending binding, without a Thread or Session. Callers can read the
/// choices but change them through the rules that keep them consistent.
/// Its Project names its machine: a first send starts the Thread there.
#[derive(Debug, Clone, PartialEq)]
pub struct DraftBinding {
    provider: ProviderChoice,
    effort: Option<String>,
    permission_mode: Option<String>,
    /// The account its Thread is pinned to from its first Session (ADR
    /// 0055); `None` follows its provider's active account.
    pin: Option<Account>,
    project: ProjectKey,
    target: DraftTarget,
}

/// A binding as it is saved across runs: its Project by the machine's
/// saved name and its id there. One saved before Projects were saved
/// with their machine names none, and is this computer's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedBinding {
    provider: ProviderChoice,
    effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    permission_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pin: Option<Account>,
    #[serde(default)]
    machine: MachineKey,
    project: ProjectId,
    target: DraftTarget,
}

impl SavedBinding {
    /// The machine its Project is on, as saved files name it.
    pub fn machine(&self) -> &MachineKey {
        &self.machine
    }

    pub fn project(&self) -> ProjectId {
        self.project
    }

    /// The binding again, its Project found as `project` (the saved
    /// machine's, held now).
    pub fn bind(self, project: ProjectKey) -> DraftBinding {
        DraftBinding {
            provider: self.provider,
            effort: self.effort,
            permission_mode: self.permission_mode,
            pin: self.pin,
            project,
            target: self.target,
        }
    }
}

impl DraftBinding {
    pub fn new(provider: ProviderChoice, project: ProjectKey, target: DraftTarget) -> Self {
        Self {
            provider,
            effort: None,
            permission_mode: None,
            pin: None,
            project,
            target,
        }
    }

    pub fn provider(&self) -> &ProviderChoice {
        &self.provider
    }

    /// None follows Settings at first send.
    pub fn effort(&self) -> Option<&str> {
        self.effort.as_deref()
    }

    /// None follows Settings (the machine's defaults) at first send.
    pub fn permission_mode(&self) -> Option<&str> {
        self.permission_mode.as_deref()
    }

    /// None follows its provider's active account at first send.
    pub fn pin(&self) -> Option<&Account> {
        self.pin.as_ref()
    }

    pub fn project(&self) -> ProjectKey {
        self.project
    }

    /// This binding as it is saved, its Project's machine saved as
    /// `machine`.
    pub fn saved(&self, machine: MachineKey) -> SavedBinding {
        SavedBinding {
            provider: self.provider.clone(),
            effort: self.effort.clone(),
            permission_mode: self.permission_mode.clone(),
            pin: self.pin.clone(),
            machine,
            project: self.project.project(),
            target: self.target.clone(),
        }
    }

    pub fn target(&self) -> &DraftTarget {
        &self.target
    }

    /// Preserve the chosen Effort only when the new Provider/model takes
    /// it. The Provider's announced catalog supplies compatibility.
    pub fn choose_provider(&mut self, provider: ProviderChoice, announced: &[ModelInfo]) {
        let ladder = efforts_for(provider.provider, provider.model.as_deref(), announced);
        if self
            .effort
            .as_ref()
            .is_some_and(|effort| !ladder.contains(effort))
        {
            self.effort = None;
        }
        if self.provider.provider != provider.provider {
            self.permission_mode = None;
            // A pin is an account of the provider it was made on.
            self.pin = None;
        }
        self.provider = provider;
    }

    pub fn choose_effort(&mut self, effort: Option<String>) {
        self.effort = effort;
    }

    pub fn choose_permission_mode(&mut self, mode: Option<String>) {
        self.permission_mode = mode;
    }

    pub fn choose_pin(&mut self, pin: Option<Account>) {
        self.pin = pin;
    }

    /// A different Project starts on its main checkout; re-picking the
    /// standing Project preserves its workspace choice.
    pub fn choose_project(&mut self, project: ProjectKey) {
        if self.project != project {
            self.choose_checkout(project);
        }
    }

    /// Choosing a folder or typed path explicitly aims at its checkout,
    /// including when that Project was already selected. A pin on the CLI
    /// sign-in is its machine's own and does not go to another; a held
    /// account is the same on every linked machine.
    pub fn choose_checkout(&mut self, project: ProjectKey) {
        if self.project.machine() != project.machine() && self.pin == Some(Account::Cli) {
            self.pin = None;
        }
        self.project = project;
        self.target = DraftTarget::Main;
    }

    pub fn choose_target(&mut self, target: DraftTarget) {
        self.target = target;
    }

    /// Interpret the choice once for both first send and file completion.
    /// This only reads `project`, the Project as its machine lists it now
    /// (none once it is no longer registered), and, when its paths are this
    /// computer's (`here`), asks whether a chosen worktree's directory
    /// still stands: bootstrap still owns worktree creation and the git
    /// adoption check, and on a machine (ADR 0026) its Server asks. Stale
    /// choices fail without selecting a different checkout or mutating the
    /// draft.
    pub fn resolve(&self, project: Option<&Project>, here: bool) -> io::Result<WorkspaceChoice> {
        let project = project.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "the chosen project is no longer registered — re-pick it",
            )
        })?;
        let repo = project.root.clone();
        Ok(match &self.target {
            DraftTarget::Main => WorkspaceChoice::Main { checkout: repo },
            DraftTarget::Branch { name } => WorkspaceChoice::Branch {
                checkout: repo,
                branch: name.clone(),
            },
            DraftTarget::NewBranch => WorkspaceChoice::NewBranch { checkout: repo },
            DraftTarget::New => WorkspaceChoice::NewWorktree { repo },
            DraftTarget::Existing { branch, path } => {
                if here && !path.is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!(
                            "worktree {branch} is gone from {} — re-pick the workspace",
                            path.display()
                        ),
                    ));
                }
                WorkspaceChoice::ExistingWorktree {
                    repo,
                    path: path.clone(),
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::AccountId;
    use crate::provider::Provider;

    fn claude() -> ProviderChoice {
        ProviderChoice {
            provider: Provider::Claude,
            model: None,
        }
    }

    fn project(machine: u32) -> ProjectKey {
        ProjectKey::fixture(machine, serde_json::from_str::<ProjectId>("7").unwrap())
    }

    fn held(id: &str) -> Account {
        Account::Held(AccountId::new(id))
    }

    /// A pin is an account of its provider: another provider drops it,
    /// another model of the same keeps it.
    #[test]
    fn another_provider_drops_the_pin() {
        let mut draft = DraftBinding::new(claude(), project(0), DraftTarget::Main);
        draft.choose_pin(Some(held("work")));
        let opus = ProviderChoice {
            provider: Provider::Claude,
            model: Some("opus".into()),
        };
        draft.choose_provider(opus, &[]);
        assert_eq!(draft.pin(), Some(&held("work")), "the same provider runs it");
        let codex = ProviderChoice {
            provider: Provider::Codex,
            model: None,
        };
        draft.choose_provider(codex, &[]);
        assert_eq!(draft.pin(), None);
    }

    /// Another machine runs a held account, the same on every linked
    /// machine, and not this machine's own CLI sign-in.
    #[test]
    fn another_machine_drops_a_cli_pin_and_keeps_a_held_one() {
        let mut draft = DraftBinding::new(claude(), project(0), DraftTarget::Main);
        draft.choose_pin(Some(held("work")));
        draft.choose_checkout(project(1));
        assert_eq!(draft.pin(), Some(&held("work")));
        draft.choose_pin(Some(Account::Cli));
        draft.choose_project(project(1));
        assert_eq!(draft.pin(), Some(&Account::Cli), "the same machine");
        draft.choose_checkout(project(0));
        assert_eq!(draft.pin(), None);
    }

    /// The pin is saved with the draft's binding and comes back with it;
    /// a binding saved before pins reads as following.
    #[test]
    fn the_pin_is_saved_with_the_binding() {
        let mut draft = DraftBinding::new(claude(), project(0), DraftTarget::Main);
        draft.choose_pin(Some(held("work")));
        let saved = serde_json::to_string(&draft.saved(MachineKey(None))).unwrap();
        let back: SavedBinding = serde_json::from_str(&saved).unwrap();
        assert_eq!(back.bind(project(0)), draft);

        let unpinned = DraftBinding::new(claude(), project(0), DraftTarget::Main);
        let saved = serde_json::to_string(&unpinned.saved(MachineKey(None))).unwrap();
        assert!(!saved.contains("pin"), "{saved}");
        let back: SavedBinding = serde_json::from_str(&saved).unwrap();
        assert_eq!(back.bind(project(0)).pin(), None);
    }
}

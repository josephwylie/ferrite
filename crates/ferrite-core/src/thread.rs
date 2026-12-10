//! One Thread's identity — the key every module files a Thread under.
//!
//! There is exactly one of these because there is exactly one Thread: the
//! store names its log directory with it, the cockpit keys its Panes on it,
//! and a Thread revived after a restart is the same Thread it was before.
//!
//! A `ThreadId` is unique only within its machine's Store: Thread 3 here
//! and Thread 3 on box are two Threads. A window that holds several
//! machines names a Thread by its `ThreadKey`, and saves it as a
//! `SavedThread` (ADR 0045).

use std::sync::atomic::{AtomicU32, Ordering};

use crate::project::ProjectId;

/// A Thread's identity. The store numbers Threads as it creates them; tests
/// mint their own.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct ThreadId(u64);

impl ThreadId {
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    pub fn get(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for ThreadId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A machine the window holds, for this run: minted as the Cockpit opens
/// its link, and never minted again, so a key from a machine that was
/// removed names nothing rather than a Thread of the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MachineId(u32);

impl MachineId {
    pub fn mint() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// Its number, for an element's id: unique for the run.
    pub fn get(self) -> u32 {
        self.0
    }

    /// One no Cockpit holds, for a test of what keys by a machine.
    #[cfg(feature = "test-support")]
    pub fn unheld() -> Self {
        Self::mint()
    }
}

/// A Thread and the machine it lives on. Only core makes one, stamping
/// the machine whose Server reported the Thread, so a key can never pair
/// a Thread with another machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ThreadKey {
    machine: MachineId,
    thread: ThreadId,
}

impl ThreadKey {
    pub fn new(machine: MachineId, thread: ThreadId) -> Self {
        Self { machine, thread }
    }

    /// A key for a test with no Cockpit behind it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture(machine: u32, thread: u64) -> Self {
        Self::new(MachineId(machine), ThreadId::new(thread))
    }

    pub fn machine(self) -> MachineId {
        self.machine
    }

    pub fn thread(self) -> ThreadId {
        self.thread
    }

    /// Another Thread of this one's machine: what this Thread's own
    /// transcript names, as a link to a Thread it spawned, is on its machine.
    pub fn sibling(self, thread: ThreadId) -> Self {
        Self::new(self.machine, thread)
    }

    /// This Thread once its machine is held again, as `machine`: its id is
    /// its machine's Store's, which a new attach does not change.
    pub fn held_again(self, machine: MachineId) -> Self {
        Self::new(machine, self.thread)
    }
}

/// A machine the window holds again, after it let go of it: held as `now`,
/// it was `was`. A machine's Thread ids are its Store's, which a new attach
/// does not change, so what the window keeps by a Thread's key moves to
/// the same Thread's new key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rehold {
    pub was: MachineId,
    pub now: MachineId,
}

impl Rehold {
    /// `thread`'s key now, when it was a Thread of the machine let go.
    pub fn key(self, thread: ThreadKey) -> Option<ThreadKey> {
        (thread.machine() == self.was).then(|| thread.held_again(self.now))
    }
}

/// A Project and the machine it is registered on: a `ProjectId` is per
/// machine too, so the same repo on two machines is two Projects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProjectKey {
    machine: MachineId,
    project: ProjectId,
}

impl ProjectKey {
    pub fn new(machine: MachineId, project: ProjectId) -> Self {
        Self { machine, project }
    }

    /// A key for a test with no Cockpit behind it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture(machine: u32, project: ProjectId) -> Self {
        Self::new(MachineId(machine), project)
    }

    pub fn machine(self) -> MachineId {
        self.machine
    }

    pub fn project(self) -> ProjectId {
        self.project
    }
}

/// A machine as it is saved and as alerts name it (ADR 0017): its target,
/// which an index moving in Settings does not change. `None` is this
/// computer.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(transparent)]
pub struct MachineKey(pub Option<String>);

/// A Thread as it is saved across runs: a `MachineId` lasts one run, so
/// the machine is named by its `MachineKey`.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SavedThread {
    pub machine: MachineKey,
    pub thread: ThreadId,
}

/// Whose a Thread is when it is not the operator's own (ADR 0037): a
/// Worker is its Task's, a Coordinator its Project's Factory's. Written
/// with the Thread and kept for its whole life. An owned Thread is an
/// ordinary Thread that the operator's own lists (the nav, the palette's
/// Thread search, the Inbox, the Attention list) and alerts leave out;
/// the API lists it, naming its owner.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadOwner {
    /// A Worker: the Task it runs a Step for, by the Task's id.
    Task(String),
    /// A Coordinator: the Project whose Factory it directs.
    Factory(crate::project::ProjectId),
}

/// The Thread on another machine whose agent started this one to do a
/// piece of work (a Delegate): that machine's Server, the label
/// it knows this machine by, and its Thread by id and title. Written with
/// the Thread and kept for its whole life; a fork is the operator's own
/// and carries none.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct DelegatedFrom {
    /// The delegating Thread's Server (`welcome`'s id).
    #[schemars(with = "String")]
    pub server: crate::server::ServerId,
    /// What the delegating machine is called there.
    pub label: String,
    /// The delegating Thread, by that Server's id for it.
    pub thread: ThreadId,
    pub title: String,
    /// The held account the delegating Thread ran on, when the Thread here
    /// is on its provider (ADR 0055): the Thread here is pinned to it, and
    /// does not start where it is not held. Absent: it follows its
    /// provider's active account here, as a CLI sign-in is no Machine's
    /// but its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<crate::account::AccountId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_thread_reads_back_as_it_was_written() {
        for machine in [MachineKey(None), MachineKey(Some("me@box".into()))] {
            let saved = SavedThread {
                machine,
                thread: ThreadId::new(3),
            };
            let json = serde_json::to_string(&saved).unwrap();
            assert_eq!(serde_json::from_str::<SavedThread>(&json).unwrap(), saved);
        }
        assert_eq!(
            serde_json::to_string(&SavedThread {
                machine: MachineKey(Some("me@box".into())),
                thread: ThreadId::new(3),
            })
            .unwrap(),
            r#"{"machine":"me@box","thread":3}"#
        );
    }
}

//! A Server's restart, as whoever asked for it sees it through (ADR 0054):
//! which Server process answers afterwards, and the mark the restart sets
//! beside the API socket while nothing listens there.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::protocol::ServerMessage;

/// How long a restart is given to come back before it reads failed.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// Why a restart failed when the Server it left answers again and says
/// nothing of why.
pub const STILL_RUNNING: &str = "The same server is still running";

/// How long a restart's mark stands: a restart's gap is a few seconds, so
/// an older mark is a restart that never finished.
pub const MARK_STANDS: Duration = Duration::from_secs(15);

/// A Server process a client reached: its boot, and the instance it says
/// it is (`None` from one from before restarts handed the boot on). A
/// restart that hands the boot on keeps `boot_id` and changes `instance`;
/// any other is a new boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub boot_id: String,
    pub instance: Option<String>,
}

/// What reaching a Server says of a restart away from another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Back {
    /// Another Server process: the restart happened.
    Restarted,
    /// The same one, which let its clients go for the restart and named
    /// its instance: the restart did not happen.
    StillRunning,
    /// No sign either way yet.
    NoSign,
}

impl Process {
    /// The process a `welcome` names; `None` for any other message.
    pub fn welcomed(welcome: &ServerMessage) -> Option<Self> {
        match welcome {
            ServerMessage::Welcome {
                boot_id, instance, ..
            } => Some(Self {
                boot_id: boot_id.clone(),
                instance: instance.clone(),
            }),
            _ => None,
        }
    }

    /// Whether it hands its boot on when it restarts, its agents running
    /// on. One that names no instance ends every Session.
    pub fn hands_over(&self) -> bool {
        self.instance.is_some()
    }

    /// What reaching `reached` says of a restart away from this process.
    /// `let_go`: this process said it is restarting and let the client go.
    /// Until then, a connection that drops is no sign.
    pub fn back(&self, reached: &Process, let_go: bool) -> Back {
        if reached != self {
            Back::Restarted
        } else if let_go && reached.hands_over() {
            Back::StillRunning
        } else {
            Back::NoSign
        }
    }
}

/// The mark beside the API socket `socket` that a restart is under way:
/// set by a Server that restarts before it lets go of the socket, taken
/// away by the next Server to listen there, or by the same one when it
/// carries on. A refused connection is a restart's gap only while it
/// stands.
pub fn mark(socket: &Path) -> PathBuf {
    socket.with_extension("restarting")
}

/// Set the mark beside `socket` for a restart of `process`, naming it.
pub fn set_mark(socket: &Path, process: &Process) -> std::io::Result<()> {
    let instance = process.instance.as_deref().unwrap_or_default();
    std::fs::write(mark(socket), format!("{}\n{instance}", process.boot_id))
}

/// The process whose restart the mark beside `socket` stands for: `None`
/// when there is none, or it names none (one a Server from before marks
/// named their process set).
pub fn marked(socket: &Path) -> Option<Process> {
    let named = std::fs::read_to_string(mark(socket)).ok()?;
    let (boot_id, instance) = named.split_once('\n')?;
    Some(Process {
        boot_id: boot_id.into(),
        instance: Some(instance.into()),
    })
}

/// Whether a restart is under way at the API socket `socket`: its mark
/// stands, set less than [`MARK_STANDS`] ago. A mark dated in the future
/// is no restart either, so a clock set back cannot hold anyone.
pub fn under_way(socket: &Path) -> bool {
    std::fs::metadata(mark(socket))
        .and_then(|mark| mark.modified())
        .is_ok_and(|set| set.elapsed().is_ok_and(|age| age < MARK_STANDS))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(boot_id: &str, instance: Option<&str>) -> Process {
        Process {
            boot_id: boot_id.into(),
            instance: instance.map(Into::into),
        }
    }

    /// Another boot, or another instance of the same boot, is a restart
    /// seen through, let go or not.
    #[test]
    fn another_process_is_a_restart_seen_through() {
        let from = process("b-1", Some("a"));
        for let_go in [false, true] {
            assert_eq!(from.back(&process("b-1", Some("b")), let_go), Back::Restarted);
            assert_eq!(from.back(&process("b-2", Some("a")), let_go), Back::Restarted);
        }
        let old = process("b-1", None);
        assert_eq!(old.back(&process("b-2", None), true), Back::Restarted);
    }

    /// The same instance after it let the client go did not restart. Before
    /// that, or from a Server that names no instance, it says nothing.
    #[test]
    fn the_same_process_fails_the_restart_only_once_it_let_go() {
        let from = process("b-1", Some("a"));
        assert_eq!(from.back(&from, true), Back::StillRunning);
        assert_eq!(from.back(&from, false), Back::NoSign);
        let old = process("b-1", None);
        assert_eq!(old.back(&old, true), Back::NoSign);
    }
}

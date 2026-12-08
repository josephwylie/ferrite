//! A Server's restart, as whoever asked for it sees it through (ADR 0054):
//! which Server process answers afterwards, and the mark the restart sets
//! beside the API socket while nothing listens there.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a restart's mark stands: a restart's gap is a few seconds, so
/// an older mark is a restart that never finished.
pub const MARK_STANDS: Duration = Duration::from_secs(15);

/// The mark beside the API socket `socket` that a restart is under way:
/// set by a Server that restarts before it lets go of the socket, taken
/// away by the next Server to listen there, or by the same one when it
/// carries on. A refused connection is a restart's gap only while it
/// stands.
pub fn mark(socket: &Path) -> PathBuf {
    socket.with_extension("restarting")
}

/// Whether a restart is under way at the API socket `socket`: its mark
/// stands, set less than [`MARK_STANDS`] ago. A mark dated in the future
/// is no restart either, so a clock set back cannot hold anyone.
pub fn under_way(socket: &Path) -> bool {
    std::fs::metadata(mark(socket))
        .and_then(|mark| mark.modified())
        .is_ok_and(|set| set.elapsed().is_ok_and(|age| age < MARK_STANDS))
}

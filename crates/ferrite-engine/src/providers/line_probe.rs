//! A Session's reader with no CLI behind it: a line in, as the CLI prints
//! it, and the events the Session sends for it out. It runs what the reader
//! thread runs, on the caller's thread.

use std::fs::File;
use std::io;
use std::process::{ChildStderr, ChildStdin, ChildStdout};
use std::sync::mpsc::Receiver;

use ferrite_core::SessionEvent;

use super::handoff::Held;
use super::process::Process;

pub struct LineProbe {
    take: Box<dyn FnMut(&str) -> bool>,
    events: Receiver<SessionEvent>,
}

impl LineProbe {
    pub fn claude() -> io::Result<Self> {
        super::claude::probe()
    }

    pub fn codex() -> io::Result<Self> {
        super::codex::probe()
    }

    pub(super) fn new(
        events: Receiver<SessionEvent>,
        take: impl FnMut(&str) -> bool + 'static,
    ) -> Self {
        Self {
            take: Box::new(take),
            events,
        }
    }

    /// Take in one line. Whether the Session goes on.
    pub fn take(&mut self, line: &str) -> bool {
        (self.take)(line)
    }

    /// What the lines taken since the last call sent. A Session holds 1024
    /// unread events; one more blocks `take`.
    pub fn events(&self) -> Vec<SessionEvent> {
        self.events.try_iter().collect()
    }
}

/// A process that is none, its pipes the null device.
pub(super) fn no_cli() -> io::Result<(Process, (ChildStdin, ChildStdout, ChildStderr))> {
    let null = || -> io::Result<Held> {
        let path = if cfg!(windows) { "NUL" } else { "/dev/null" };
        Ok(File::options().read(true).write(true).open(path)?.into())
    };
    let process = Process::none(
        #[cfg(windows)]
        null()?,
    );
    Ok((process, (null()?.into(), null()?.into(), null()?.into())))
}

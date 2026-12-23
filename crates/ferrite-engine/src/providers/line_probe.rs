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

/// `no_cli`, and what is written to it.
#[cfg(test)]
pub(super) fn no_cli_heard() -> (Process, (ChildStdin, ChildStdout, ChildStderr), impl Iterator<Item = serde_json::Value>) {
    use std::io::BufRead;
    let (process, (_, stdout, stderr)) = no_cli().unwrap();
    let (heard, stdin) = io::pipe().unwrap();
    #[cfg(windows)]
    let stdin = std::os::windows::io::OwnedHandle::from(stdin);
    #[cfg(unix)]
    let stdin = std::os::fd::OwnedFd::from(stdin);
    let lines = io::BufReader::new(heard).lines();
    let said = lines.map(|line| serde_json::from_str(&line.unwrap()).unwrap());
    (process, (stdin.into(), stdout, stderr), said)
}

#[cfg(test)]
mod tests {
    use ferrite_core::SessionEvent;

    use super::LineProbe;

    const BANNER: &str = "Update available! Run: npm i -g the-cli";

    #[test]
    fn claude_passes_over_a_line_that_is_not_json_and_goes_on() {
        let mut probe = LineProbe::claude().unwrap();
        assert!(probe.take(BANNER));
        assert!(probe.events().is_empty());
        let word = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}}"#;
        assert!(probe.take(word));
        let texts: Vec<_> = probe
            .events()
            .into_iter()
            .filter_map(|event| match event {
                SessionEvent::TextDelta { text } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["hi"]);
    }

    #[test]
    fn codex_passes_over_a_line_that_is_not_json_and_goes_on() {
        let mut probe = LineProbe::codex().unwrap();
        assert!(probe.take(BANNER));
        assert!(probe.events().is_empty());
    }
}

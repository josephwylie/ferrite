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

/// `no_cli`, but for its stdin, which is a process that says back each line.
#[cfg(test)]
pub(super) fn echoing_cli() -> (Process, (ChildStdin, ChildStdout, ChildStderr), std::process::Child) {
    use std::process::{Command, Stdio};
    let mut echo = match cfg!(windows) {
        true => Command::new("findstr"),
        false => Command::new("grep"),
    };
    let mut echo = echo.arg("^").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (process, (_, stdout, stderr)) = no_cli().unwrap();
    (process, (echo.stdin.take().unwrap(), stdout, stderr), echo)
}

/// The lines `echo` was told, once nobody holds its stdin.
#[cfg(test)]
pub(super) fn told(echo: std::process::Child) -> Vec<serde_json::Value> {
    let said = echo.wait_with_output().unwrap().stdout;
    String::from_utf8(said).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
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

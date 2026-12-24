//! What a Session writes to its CLI, in the order it was said. A prompt can
//! name files that are read as it is written, and whoever sends it does not
//! wait for the disk (ADR 0009): a thread reads them, and all that is said
//! meanwhile goes out behind that prompt.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use serde_json::Value;

type Make = Box<dyn FnOnce() -> Value + Send>;

pub(super) struct Outbox<W> {
    stdin: Arc<Mutex<W>>,
    /// What waits behind a line being made; `None` while none is.
    waiting: Arc<Mutex<Option<VecDeque<Make>>>>,
}

impl<W> Clone for Outbox<W> {
    fn clone(&self) -> Self {
        Self {
            stdin: Arc::clone(&self.stdin),
            waiting: Arc::clone(&self.waiting),
        }
    }
}

impl<W: Write + Send + 'static> Outbox<W> {
    pub(super) fn new(stdin: Arc<Mutex<W>>) -> Self {
        Self {
            stdin,
            waiting: Arc::default(),
        }
    }

    /// Write `line`, or have it follow what is still being made. One that
    /// follows and then fails has found the CLI gone, which its output's
    /// end reports.
    pub(super) fn write(&self, line: &Value) -> io::Result<()> {
        if let Some(waiting) = lock(&self.waiting).as_mut() {
            let line = line.clone();
            waiting.push_back(Box::new(move || line));
            return Ok(());
        }
        write_line(&self.stdin, line)
    }

    /// `write` the line `make` gives. One that `reads` files is made on a
    /// thread of its own.
    pub(super) fn write_made(&self, reads: bool, make: impl FnOnce() -> Value + Send + 'static) -> io::Result<()> {
        let mut waiting = lock(&self.waiting);
        if let Some(waiting) = waiting.as_mut() {
            waiting.push_back(Box::new(make));
            return Ok(());
        }
        if !reads {
            drop(waiting);
            return write_line(&self.stdin, &make());
        }
        let outbox = self.clone();
        thread::Builder::new().name("ferrite-prompt-files".into()).spawn(move || {
            ferrite_core::spawn::serve_the_operator();
            outbox.write_out(Box::new(make));
        })?;
        *waiting = Some(VecDeque::new());
        Ok(())
    }

    /// Whether a line is still being made.
    pub(super) fn busy(&self) -> bool {
        lock(&self.waiting).is_some()
    }

    fn write_out(&self, first: Make) {
        let mut next = Some(first);
        while let Some(make) = next {
            let _ = write_line(&self.stdin, &make());
            let mut waiting = lock(&self.waiting);
            next = waiting.as_mut().and_then(VecDeque::pop_front);
            if next.is_none() {
                *waiting = None;
            }
        }
    }
}

/// Whether `text` names a file its provider reads as it is written.
pub(super) fn names_files(text: &str, cwd: Option<&Path>) -> bool {
    !ferrite_core::prompt_files::paths(&ferrite_core::replies::authored(text), cwd).is_empty()
}

/// One whole line: the readers of a Session write its answers beside it, and
/// none may come apart.
pub(super) fn write_line(stdin: &Mutex<impl Write>, value: &Value) -> io::Result<()> {
    let mut line = serde_json::to_string(value).map_err(io::Error::other)?;
    line.push('\n');
    let mut stdin = lock(stdin);
    stdin.write_all(line.as_bytes())?;
    stdin.flush()
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    use serde_json::json;

    use super::*;

    #[test]
    fn what_is_said_while_a_prompt_reads_its_files_goes_out_behind_it() {
        let stdin = Arc::new(Mutex::new(Vec::new()));
        let outbox = Outbox::new(Arc::clone(&stdin));
        let (read, reading) = channel::<()>();
        outbox
            .write_made(true, move || {
                reading.recv().unwrap();
                json!("a prompt and its picture")
            })
            .unwrap();
        outbox.write(&json!("stop")).unwrap();
        outbox.write_made(false, || json!("another prompt")).unwrap();
        assert!(outbox.busy());
        assert!(stdin.lock().unwrap().is_empty());

        read.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while outbox.busy() {
            assert!(Instant::now() < deadline, "never all written");
            thread::sleep(Duration::from_millis(1));
        }
        outbox.write(&json!("last")).unwrap();
        assert_eq!(
            String::from_utf8(stdin.lock().unwrap().clone()).unwrap(),
            "\"a prompt and its picture\"\n\"stop\"\n\"another prompt\"\n\"last\"\n"
        );
    }
}

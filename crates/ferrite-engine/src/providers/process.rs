//! A child the Server holds, with everything it starts: a provider's
//! process, or one the Server runs for the operator. One this Server
//! spawned, or one it adopted from the Server before it (`handoff`).
//! Either way it is a pid and, on Windows, a handle to the process and one
//! to the job holding its tree, so what its holder asks of it is the same
//! whichever it is. A child spawned as a tree (`tree`) leads a process
//! group of its own on Unix, and on Windows is in a job when one can be
//! had.
//!
//! On Unix an adopted process is still this process's child: the Server
//! before it `exec`ed into this one, so `waitpid` reaps it as it would
//! one spawned here, and its pid, its group's too, is not another's
//! until it is reaped.

use std::io::{self, Read};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::io::{AsHandle, AsRawHandle, OwnedHandle};
#[cfg(windows)]
use std::os::windows::process::ExitStatusExt;

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;

#[cfg(windows)]
use ferrite_core::job::Job;
use super::handoff::{Held, ProcessHandoff};

const POLL: Duration = Duration::from_millis(25);
/// How long a stopped run's output is waited for: whatever it started
/// that outlived the stop may still hold its pipes.
pub(crate) const DRAIN: Duration = Duration::from_secs(1);

pub(crate) struct Process {
    pid: u32,
    #[cfg(windows)]
    handle: OwnedHandle,
    /// The job holding its tree: how a kill reaches all of it. Without one
    /// a kill reaches the process alone, and it is never handed over.
    #[cfg(windows)]
    job: Option<Job>,
    /// It leads a process group holding all it starts: a kill is sent to
    /// the group.
    #[cfg(unix)]
    group: bool,
    /// How it exited, once reaped. Unix: a reaped pid may be another
    /// process's, so this one is never signalled again.
    status: Option<ExitStatus>,
    /// Given up to a hand-off (`release`): ending or dropping this ends
    /// nothing.
    released: bool,
}

/// A child's pipes, each one its command piped.
pub(crate) type Pipes = (Option<ChildStdin>, Option<ChildStdout>, Option<ChildStderr>);

/// The terminal a child runs on (`Process::on_terminal`): what it wrote,
/// both streams in one, and its keyboard. Dropped, the terminal closes.
pub(crate) struct Terminal {
    pub(crate) master: Box<dyn portable_pty::MasterPty + Send>,
    pub(crate) reader: Box<dyn Read + Send>,
    pub(crate) writer: Box<dyn std::io::Write + Send>,
}

impl Process {
    /// A child this Server spawned into `job`, its pipes already taken.
    #[cfg(windows)]
    pub(crate) fn spawned(child: Child, job: Job) -> Self {
        Self {
            pid: child.id(),
            handle: OwnedHandle::from(child),
            job: Some(job),
            status: None,
            released: false,
        }
    }

    /// A child this Server spawned, its pipes already taken. Dropping a
    /// `Child` on Unix neither waits nor kills: the pid is all it was.
    #[cfg(unix)]
    pub(crate) fn spawned(child: Child) -> Self {
        Self {
            pid: child.id(),
            group: false,
            status: None,
            released: false,
        }
    }

    /// No process at all, for a Session whose lines are given by hand
    /// (`line_probe`). Ending or dropping it ends nothing: on Unix a signal
    /// to its pid, 0, would reach this process and its whole group.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn none(#[cfg(windows)] handle: OwnedHandle) -> Self {
        Self {
            pid: 0,
            #[cfg(windows)]
            handle,
            #[cfg(windows)]
            job: None,
            #[cfg(unix)]
            group: false,
            status: None,
            released: true,
        }
    }

    /// Spawn `command` with all it will start: in a process group of its
    /// own on Unix, in a job on Windows when one can be had. Its pipes are
    /// taken, for the caller.
    pub(crate) fn tree(mut command: Command) -> io::Result<(Self, Pipes)> {
        ferrite_core::disk::pump::waits();
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn()?;
        let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        #[cfg(windows)]
        let job = Job::assign(&child).ok();
        let process = Self {
            pid: child.id(),
            #[cfg(windows)]
            handle: OwnedHandle::from(child),
            #[cfg(windows)]
            job,
            #[cfg(unix)]
            group: true,
            status: None,
            released: false,
        };
        Ok((process, pipes))
    }

    /// Spawn `command` on a terminal of its own, `columns` wide, with all
    /// it will start, as `tree` does: on Unix the terminal makes it lead a
    /// session, so its group is its own. Answers the terminal, which must
    /// outlive it, what it writes, and its keyboard.
    pub(crate) fn on_terminal(command: &Command, columns: u16) -> io::Result<(Self, Terminal)> {
        let size = portable_pty::PtySize {
            rows: 50,
            cols: columns,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = portable_pty::native_pty_system()
            .openpty(size)
            .map_err(io::Error::other)?;
        let mut builder = portable_pty::CommandBuilder::new(command.get_program());
        builder.args(command.get_args());
        for (key, value) in command.get_envs() {
            match value {
                Some(value) => builder.env(key, value),
                None => builder.env_remove(key),
            }
        }
        match command.get_current_dir() {
            Some(dir) => builder.cwd(dir),
            None => builder.cwd(std::env::current_dir()?),
        }
        let child = pair.slave.spawn_command(builder).map_err(io::Error::other)?;
        // The terminal ends once the child and all it started let go of it.
        drop(pair.slave);
        let pid = child.process_id().ok_or_else(|| io::Error::other("the terminal's child has no pid"))?;
        #[cfg(windows)]
        let handle = {
            let raw = child
                .as_raw_handle()
                .ok_or_else(|| io::Error::other("the terminal's child has no handle"))?;
            // SAFETY: `child` holds the handle open for this borrow.
            unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(raw) }.try_clone_to_owned()?
        };
        #[cfg(windows)]
        let job = Job::assign(&handle).ok();
        // This process reaps it, by its pid: dropping the box neither
        // waits nor kills.
        drop(child);
        let reader = pair.master.try_clone_reader().map_err(io::Error::other)?;
        let writer = pair.master.take_writer().map_err(io::Error::other)?;
        let process = Self {
            pid,
            #[cfg(windows)]
            handle,
            #[cfg(windows)]
            job,
            #[cfg(unix)]
            group: true,
            status: None,
            released: false,
        };
        Ok((
            process,
            Terminal {
                master: pair.master,
                reader,
                writer,
            },
        ))
    }

    /// The process a hand-off carried, and its stdin, stdout and stderr.
    /// From here this owns it: dropping it ends it.
    pub(crate) fn adopt(handoff: ProcessHandoff) -> (Self, Held, Held, Held) {
        let process = Self {
            pid: handoff.pid,
            #[cfg(windows)]
            handle: handoff.process,
            #[cfg(windows)]
            job: Some(Job::adopt(handoff.job)),
            #[cfg(unix)]
            group: handoff.group,
            status: None,
            released: false,
        };
        (process, handoff.stdin, handoff.stdout, handoff.stderr)
    }

    pub(crate) fn id(&self) -> u32 {
        self.pid
    }

    /// The process whoever watches memory should meter: under a Windows
    /// `.cmd` shim, the CLI beneath the cmd.exe wrapper.
    pub(crate) fn watchdog_pid(&self) -> u32 {
        #[cfg(windows)]
        return self
            .job
            .as_ref()
            .map_or(self.pid, |job| job.watchdog_pid(self.pid));
        #[cfg(unix)]
        return self.pid;
    }

    /// Another handle to the job holding its tree, the caller's own.
    #[cfg(windows)]
    pub(crate) fn own_job(&self) -> Option<OwnedHandle> {
        self.job.as_ref()?.handle().try_clone_to_owned().ok()
    }

    /// End the process, with all it started, and wait for it. On Windows
    /// the job takes the whole tree down first: killing only a `.cmd`
    /// shim's wrapper would orphan the CLI beneath it. Failures are
    /// ignored: closing the job is the backstop. One given up (`release`) is
    /// another's to end.
    pub(crate) fn end(&mut self) {
        if self.released {
            return;
        }
        let _ = self.kill();
        let _ = self.wait();
    }

    #[cfg(windows)]
    fn kill(&mut self) -> io::Result<()> {
        use windows_sys::Win32::System::Threading::TerminateProcess;
        if let Some(job) = &self.job {
            job.terminate();
        }
        // SAFETY: the handle is owned, so valid for `self`'s life. One that
        // already exited refuses, which is no failure.
        if unsafe { TerminateProcess(self.handle.as_raw_handle(), 1) } == 0
            && matches!(self.try_wait(), Ok(None))
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(unix)]
    fn kill(&mut self) -> io::Result<()> {
        if self.status.is_some() {
            return Ok(());
        }
        let pid = self.pid as libc::pid_t;
        // SAFETY: a plain system call on a pid that is this process's
        // unreaped child, so still the same process, and still its group's
        // id when it leads one.
        if unsafe { libc::kill(if self.group { -pid } else { pid }, libc::SIGKILL) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// How it exited, without blocking; `None` while it runs.
    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.status.is_none() {
            self.status = self.reap(false)?;
        }
        Ok(self.status)
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        let status = self.reap(true)?.expect("a blocking wait answers");
        self.status = Some(status);
        Ok(status)
    }

    #[cfg(windows)]
    fn reap(&self, block: bool) -> io::Result<Option<ExitStatus>> {
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, WaitForSingleObject, INFINITE,
        };
        let handle = self.handle.as_raw_handle();
        // SAFETY: the handle is owned, so valid for `self`'s life.
        match unsafe { WaitForSingleObject(handle, if block { INFINITE } else { 0 }) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0u32;
                // SAFETY: as above; `code` outlives the call.
                if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(Some(ExitStatus::from_raw(code)))
            }
            _ => Err(io::Error::last_os_error()),
        }
    }

    #[cfg(unix)]
    fn reap(&self, block: bool) -> io::Result<Option<ExitStatus>> {
        let mut status = 0;
        loop {
            // SAFETY: `status` outlives the call; the pid is this
            // process's child.
            let reaped = unsafe {
                libc::waitpid(
                    self.pid as libc::pid_t,
                    &mut status,
                    if block { 0 } else { libc::WNOHANG },
                )
            };
            match reaped {
                0 => return Ok(None),
                -1 => {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
                _ => return Ok(Some(ExitStatus::from_raw(status))),
            }
        }
    }

    /// Refuses (`Unsupported`) what `release` cannot give up, before
    /// anything is stopped for it.
    pub(crate) fn transferable(&self) -> io::Result<()> {
        #[cfg(windows)]
        self.job()?;
        Ok(())
    }

    /// The job `release` hands over: a process outside one never is, since
    /// whoever took it on could end it alone, orphaning the CLI beneath a
    /// `.cmd` shim's wrapper.
    #[cfg(windows)]
    fn job(&self) -> io::Result<&Job> {
        self.job.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "a process outside a job is never handed over",
            )
        })
    }

    /// Give the process up without ending it, with its pipes, for whoever
    /// takes it on (`Session::freeze`). The handles are this process's
    /// own second ones: those held here close with it and end nothing,
    /// since the job lives on while the hand-off holds a handle to it.
    pub(crate) fn release(
        &mut self,
        stdin: Held,
        stdout: Held,
        stderr: Held,
    ) -> io::Result<ProcessHandoff> {
        let handoff = ProcessHandoff {
            pid: self.pid,
            #[cfg(windows)]
            process: self.handle.as_handle().try_clone_to_owned()?,
            #[cfg(windows)]
            job: self.job()?.handle().try_clone_to_owned()?,
            #[cfg(unix)]
            group: self.group,
            stdin,
            stdout,
            stderr,
        };
        self.released = true;
        Ok(handoff)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.status.is_none() {
            self.end();
        }
    }
}

/// How `process` exited, waited for: polled, never blocking, so whoever
/// ends it can always take this lock, as a Session's `Drop` ends a CLI that
/// closed its output without exiting.
pub(crate) fn reap(process: &Mutex<Process>) -> io::Result<ExitStatus> {
    loop {
        let status = process
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .try_wait()?;
        if let Some(status) = status {
            return Ok(status);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Run `command` to its end, with nothing on its input: what it wrote, or
/// `TimedOut` once `deadline` passed, when it is stopped with everything it
/// started.
pub fn within(mut command: Command, deadline: Duration) -> io::Result<Output> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let (mut process, (_, stdout, stderr)) = Process::tree(command)?;
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        let (tx, rx) = mpsc::channel();
        if let Some(mut pipe) = pipe {
            thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                let _ = tx.send(bytes);
            });
        }
        rx
    };
    let stdout = read(stdout.map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let stderr = read(stderr.map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let ends = Instant::now() + deadline;
    let status = loop {
        if let Some(status) = process.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= ends {
            process.end();
            break None;
        }
        thread::sleep(POLL);
    };
    let drained = Instant::now() + DRAIN;
    let output = |rx: mpsc::Receiver<Vec<u8>>| rx.recv_timeout(drained.saturating_duration_since(Instant::now())).unwrap_or_default();
    let (stdout, stderr) = (output(stdout), output(stderr));
    match status {
        Some(status) => Ok(Output { status, stdout, stderr }),
        None => Err(io::Error::new(io::ErrorKind::TimedOut, "it did not finish in its time")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shell that starts a command that never ends, as a tool waiting on
    /// a prompt does, and holds its pipes open.
    fn never_ending() -> Command {
        if cfg!(windows) {
            let mut command = Command::new("cmd");
            command.args(["/C", "ping -n 60 127.0.0.1 & echo done"]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 60; echo done"]);
            command
        }
    }

    #[test]
    fn a_run_that_does_not_end_is_stopped_with_all_it_started() {
        let started = Instant::now();
        let error = within(never_ending(), Duration::from_millis(500)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_millis(500) + DRAIN,
            "the command it started held the pipes: it was not stopped ({:?})",
            started.elapsed()
        );

        let mut echo = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
        echo.args(if cfg!(windows) { ["/C", "echo said"] } else { ["-c", "echo said"] });
        let output = within(echo, Duration::from_secs(30)).unwrap();
        assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "said", "{output:?}");
    }

    /// Whoever gave a process up may still be told to end it: it is another's
    /// by then.
    #[test]
    fn a_process_given_up_is_not_ended_by_whoever_gave_it_up() {
        let mut command = never_ending();
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let (mut process, (stdin, stdout, stderr)) = Process::tree(command).unwrap();
        let handoff = process
            .release(stdin.unwrap().into(), stdout.unwrap().into(), stderr.unwrap().into())
            .unwrap();
        process.end();
        let (mut taken, _stdin, _stdout, _stderr) = Process::adopt(handoff);
        assert!(matches!(taken.try_wait(), Ok(None)), "it was ended");
    }
}

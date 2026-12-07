//! A provider's process: one this Server spawned, or one it adopted from
//! the Server before it (`handoff`). Either way it is a pid and, on
//! Windows, a handle to the process and one to the job holding its tree,
//! so what the Session asks of it is the same whichever it is.
//!
//! On Unix an adopted process is still this process's child: the Server
//! before it `exec`ed into this one, so `waitpid` reaps it as it would
//! one spawned here.

use std::io;
use std::process::{Child, ExitStatus};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::io::{AsHandle, AsRawHandle, OwnedHandle};
#[cfg(windows)]
use std::os::windows::process::ExitStatusExt;

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;

#[cfg(windows)]
use super::job::SessionJob;
use super::handoff::{Held, ProcessHandoff};

pub(crate) struct Process {
    pid: u32,
    #[cfg(windows)]
    handle: OwnedHandle,
    #[cfg(windows)]
    job: SessionJob,
    /// How it exited, once reaped. Unix: a reaped pid may be another
    /// process's, so this one is never signalled again.
    status: Option<ExitStatus>,
    /// Given up to a hand-off (`release`): dropping this ends nothing.
    released: bool,
}

impl Process {
    /// A child this Server spawned, its pipes already taken.
    #[cfg(windows)]
    pub(crate) fn spawned(child: Child, job: SessionJob) -> Self {
        Self {
            pid: child.id(),
            handle: OwnedHandle::from(child),
            job,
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
            status: None,
            released: false,
        }
    }

    /// The process a hand-off carried, and its stdin, stdout and stderr.
    /// From here this owns it: dropping it ends it.
    pub(crate) fn adopt(handoff: ProcessHandoff) -> (Self, Held, Held, Held) {
        let process = Self {
            pid: handoff.pid,
            #[cfg(windows)]
            handle: handoff.process,
            #[cfg(windows)]
            job: SessionJob::adopt(handoff.job),
            status: None,
            released: false,
        };
        (process, handoff.stdin, handoff.stdout, handoff.stderr)
    }

    /// The process whoever watches memory should meter: under a Windows
    /// `.cmd` shim, the CLI beneath the cmd.exe wrapper.
    pub(crate) fn watchdog_pid(&self) -> u32 {
        #[cfg(windows)]
        return self.job.watchdog_pid(self.pid);
        #[cfg(unix)]
        return self.pid;
    }

    /// End the process and wait for it. On Windows the job takes the whole
    /// tree down first: killing only a `.cmd` shim's wrapper would orphan
    /// the CLI beneath it. Failures are ignored, as `Child::kill`'s were:
    /// closing the job is the backstop.
    pub(crate) fn end(&mut self) {
        let _ = self.kill();
        let _ = self.wait();
    }

    #[cfg(windows)]
    fn kill(&mut self) -> io::Result<()> {
        use windows_sys::Win32::System::Threading::TerminateProcess;
        self.job.terminate();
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
        // SAFETY: a plain system call on a pid that is this process's
        // unreaped child, so still the same process.
        if unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGKILL) } != 0 {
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
            job: self.job.handle().try_clone_to_owned()?,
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
        if !self.released && self.status.is_none() {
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

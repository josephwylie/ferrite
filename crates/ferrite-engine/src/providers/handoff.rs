//! A Session handed from one Server process to the one that replaces it
//! on a restart, its provider's process running on throughout
//! (`Session::freeze`, `Spawner::thaw`).
//!
//! A hand-off has two forms. As `freeze` makes it, it holds the process's
//! handles as this process owns them (`Held`): one that is never written
//! down, which `Spawner::thaw` takes back here when a restart fails. To
//! reach a successor it is `transfer`red into that process, which yields
//! the same document with the handle values valid there (`Transferred`):
//! the only form that serializes, so a hand-off can never be written down
//! holding values that mean something only here. The successor `adopt`s
//! those values back into owned handles.
//!
//! Windows duplicates each handle into the successor, never making one
//! inheritable: an inheritable handle leaks into any child started at the
//! same moment. Unix keeps the very descriptors across `exec`, the
//! successor being the same process.

use std::io;

use serde::{Deserialize, Serialize};

use ferrite_core::provider::Provider;

/// A handle this process owns.
#[cfg(windows)]
pub type Held = std::os::windows::io::OwnedHandle;
#[cfg(unix)]
pub type Held = std::os::fd::OwnedFd;

/// A handle's value in the process it was transferred to.
#[cfg(windows)]
pub type Transferred = u64;
#[cfg(unix)]
pub type Transferred = std::os::fd::RawFd;

/// One Session, frozen.
#[derive(Debug, Serialize, Deserialize)]
pub enum SessionHandoff<H = Held> {
    /// A provider's CLI, running on: every real adapter's.
    Cli(CliHandoff<H>),
    /// A Session with no process of its own (a scripted one, in a test):
    /// its state is all there is to carry.
    Processless {
        provider: Provider,
        state: serde_json::Value,
    },
}

/// A provider's CLI, frozen: its process, the bytes its reader had taken
/// from stdout and not yet parsed, and the adapter's own state (`adapter`,
/// private to the provider that froze it).
#[derive(Debug, Serialize, Deserialize)]
pub struct CliHandoff<H = Held> {
    pub provider: Provider,
    pub process: ProcessHandoff<H>,
    /// Read from stdout before the freeze and not yet parsed: read before
    /// the pipe when the Session thaws.
    pub unread: Vec<u8>,
    pub adapter: serde_json::Value,
}

/// A provider's process and its pipes. On Windows also the job holding
/// its tree: a job dies with its last handle, and its processes with it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessHandoff<H = Held> {
    pub pid: u32,
    #[cfg(windows)]
    pub(crate) process: H,
    #[cfg(windows)]
    pub(crate) job: H,
    /// It leads a process group holding all it started, so ending it is
    /// sent to the group.
    #[cfg(unix)]
    #[serde(default)]
    pub(crate) group: bool,
    pub(crate) stdin: H,
    pub(crate) stdout: H,
    pub(crate) stderr: H,
}

impl<H> SessionHandoff<H> {
    /// The CLI's hand-off: what every real adapter thaws from.
    pub fn into_cli(self) -> io::Result<CliHandoff<H>> {
        match self {
            Self::Cli(cli) => Ok(cli),
            Self::Processless { provider, .. } => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("this {provider} hand-off has no process to take over"),
            )),
        }
    }
}

impl SessionHandoff {
    /// The hand-off as `successor` will hold it (`CliHandoff::transfer`).
    #[cfg(windows)]
    pub fn transfer(
        &self,
        successor: std::os::windows::io::BorrowedHandle<'_>,
    ) -> io::Result<SessionHandoff<Transferred>> {
        Ok(match self {
            Self::Cli(cli) => SessionHandoff::Cli(cli.transfer(successor)?),
            Self::Processless { provider, state } => SessionHandoff::Processless {
                provider: *provider,
                state: state.clone(),
            },
        })
    }

    /// The hand-off as this process will hold it after `exec`
    /// (`CliHandoff::transfer`).
    #[cfg(unix)]
    pub fn transfer(&self) -> SessionHandoff<Transferred> {
        match self {
            Self::Cli(cli) => SessionHandoff::Cli(cli.transfer()),
            Self::Processless { provider, state } => SessionHandoff::Processless {
                provider: *provider,
                state: state.clone(),
            },
        }
    }

    /// Let the pipes survive `exec`, or no longer
    /// (`CliHandoff::keep_across_exec`).
    #[cfg(unix)]
    pub fn keep_across_exec(&self, keep: bool) -> io::Result<()> {
        match self {
            Self::Cli(cli) => cli.keep_across_exec(keep),
            Self::Processless { .. } => Ok(()),
        }
    }

    /// End the process this holds, with all it started: a hand-off no
    /// Server will take on.
    pub fn end(self) {
        if let Self::Cli(cli) = self {
            cli.process.end();
        }
    }
}

impl<H: Clone> SessionHandoff<H> {
    /// Its process, by its handles alone.
    pub fn process(&self) -> Option<ProcessHandoff<H>> {
        match self {
            Self::Cli(cli) => Some(cli.process.clone()),
            Self::Processless { .. } => None,
        }
    }
}

impl SessionHandoff<Transferred> {
    /// Whether its provider's adapter here can read what it holds, as it
    /// does when it thaws. A Session with no process answers for itself then.
    pub fn check(&self) -> io::Result<()> {
        let Self::Cli(cli) = self else {
            return Ok(());
        };
        match cli.provider {
            Provider::Claude => super::claude::carried(&cli.adapter).map(drop),
            Provider::Codex => super::codex::carried(&cli.adapter).map(drop),
            _ => super::acp::carried(&cli.adapter).map(drop),
        }
    }

    /// Own the handles a predecessor transferred into this process
    /// (`CliHandoff::adopt`).
    ///
    /// # Safety
    ///
    /// As `CliHandoff::adopt`'s.
    pub unsafe fn adopt(self) -> io::Result<SessionHandoff> {
        Ok(match self {
            // SAFETY: the caller's.
            Self::Cli(cli) => SessionHandoff::Cli(unsafe { cli.adopt() }?),
            Self::Processless { provider, state } => {
                SessionHandoff::Processless { provider, state }
            }
        })
    }
}

impl CliHandoff {
    /// The hand-off as `successor` will hold it: each handle duplicated
    /// into that process, which needs `PROCESS_DUP_HANDLE` (a process this
    /// one started has it). The handles here stay this process's, so a
    /// restart that fails after this still thaws from them.
    #[cfg(windows)]
    pub fn transfer(
        &self,
        successor: std::os::windows::io::BorrowedHandle<'_>,
    ) -> io::Result<CliHandoff<Transferred>> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let into = |handle: &Held| -> io::Result<Transferred> {
            let mut target: HANDLE = std::ptr::null_mut();
            // SAFETY: both process handles and the source handle are valid
            // for the call; `target` outlives it. Not inheritable.
            let duplicated = unsafe {
                DuplicateHandle(
                    GetCurrentProcess(),
                    handle.as_raw_handle(),
                    successor.as_raw_handle(),
                    &mut target,
                    0,
                    0,
                    DUPLICATE_SAME_ACCESS,
                )
            };
            if duplicated == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(target as Transferred)
        };
        let process = &self.process;
        Ok(CliHandoff {
            provider: self.provider,
            process: ProcessHandoff {
                pid: process.pid,
                process: into(&process.process)?,
                job: into(&process.job)?,
                stdin: into(&process.stdin)?,
                stdout: into(&process.stdout)?,
                stderr: into(&process.stderr)?,
            },
            unread: self.unread.clone(),
            adapter: self.adapter.clone(),
        })
    }

    /// The hand-off as this process will hold it after `exec`: the same
    /// descriptors, once `keep_across_exec` has run.
    #[cfg(unix)]
    pub fn transfer(&self) -> CliHandoff<Transferred> {
        use std::os::fd::AsRawFd;
        let process = &self.process;
        CliHandoff {
            provider: self.provider,
            process: ProcessHandoff {
                pid: process.pid,
                group: process.group,
                stdin: process.stdin.as_raw_fd(),
                stdout: process.stdout.as_raw_fd(),
                stderr: process.stderr.as_raw_fd(),
            },
            unread: self.unread.clone(),
            adapter: self.adapter.clone(),
        }
    }

    /// Let the pipes survive `exec` (`ProcessHandoff::keep_across_exec`).
    #[cfg(unix)]
    pub fn keep_across_exec(&self, keep: bool) -> io::Result<()> {
        self.process.keep_across_exec(keep)
    }
}

impl ProcessHandoff {
    /// End the process, with all it started, and its pipes: one no Server
    /// will take on.
    pub fn end(self) {
        super::process::Process::adopt(self).0.end();
    }

    /// Let the pipes survive `exec`: called last before it, since until
    /// `exec` every child started would inherit them too, one another
    /// thread starts meanwhile included. Adopting sets close-on-exec again,
    /// as does `keep: false` when `exec` failed.
    #[cfg(unix)]
    fn keep_across_exec(&self, keep: bool) -> io::Result<()> {
        for fd in [&self.stdin, &self.stdout, &self.stderr] {
            close_on_exec(fd, !keep)?;
        }
        Ok(())
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ProcessHandoff<Transferred> {
    /// `command`, started here with its pipes and given up to a hand-off this
    /// same process is to take, as after an `exec`.
    pub fn started(mut command: std::process::Command) -> io::Result<Self> {
        use std::process::Stdio;
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let (mut process, pipes) = super::process::Process::tree(command)?;
        let (Some(stdin), Some(stdout), Some(stderr)) = pipes else {
            unreachable!("each was asked for");
        };
        let held = process.release(stdin.into(), stdout.into(), stderr.into())?;
        #[cfg(windows)]
        let value = |handle: Held| std::os::windows::io::IntoRawHandle::into_raw_handle(handle) as Transferred;
        #[cfg(unix)]
        let value = std::os::fd::IntoRawFd::into_raw_fd;
        Ok(Self {
            pid: held.pid,
            #[cfg(windows)]
            process: value(held.process),
            #[cfg(windows)]
            job: value(held.job),
            #[cfg(unix)]
            group: held.group,
            stdin: value(held.stdin),
            stdout: value(held.stdout),
            stderr: value(held.stderr),
        })
    }
}

impl CliHandoff<Transferred> {
    /// Own the handles a predecessor transferred into this process.
    ///
    /// # Safety
    ///
    /// As `ProcessHandoff::adopt`'s.
    pub unsafe fn adopt(self) -> io::Result<CliHandoff> {
        Ok(CliHandoff {
            provider: self.provider,
            // SAFETY: the caller's.
            process: unsafe { self.process.adopt() }?,
            unread: self.unread,
            adapter: self.adapter,
        })
    }
}

impl ProcessHandoff<Transferred> {
    /// Own the handles a predecessor transferred into this process: every
    /// one owned before anything can fail, so a failure leaves none
    /// unowned, and ends the process, with all it started.
    ///
    /// # Safety
    ///
    /// Each value names a handle transferred into this process for this
    /// hand-off (`transfer`), adopted at most once and owned by nothing
    /// else here.
    pub unsafe fn adopt(self) -> io::Result<ProcessHandoff> {
        #[cfg(windows)]
        let own = |value: Transferred| {
            use std::os::windows::io::FromRawHandle;
            // SAFETY: the caller's.
            unsafe { Held::from_raw_handle(value as std::os::windows::io::RawHandle) }
        };
        #[cfg(unix)]
        let own = |value: Transferred| {
            use std::os::fd::FromRawFd;
            // SAFETY: the caller's.
            unsafe { Held::from_raw_fd(value) }
        };
        let process = ProcessHandoff {
            pid: self.pid,
            #[cfg(windows)]
            process: own(self.process),
            #[cfg(windows)]
            job: own(self.job),
            #[cfg(unix)]
            group: self.group,
            stdin: own(self.stdin),
            stdout: own(self.stdout),
            stderr: own(self.stderr),
        };
        // Kept across `exec` to get here, the pipes are no child's to
        // inherit from now on.
        #[cfg(unix)]
        if let Err(error) = process.keep_across_exec(false) {
            process.end();
            return Err(error);
        }
        Ok(process)
    }
}

/// A second handle to what `of` holds, this process's own.
#[cfg(windows)]
pub(crate) fn duplicate(of: &impl std::os::windows::io::AsHandle) -> io::Result<Held> {
    of.as_handle().try_clone_to_owned()
}
#[cfg(unix)]
pub(crate) fn duplicate(of: &impl std::os::fd::AsFd) -> io::Result<Held> {
    of.as_fd().try_clone_to_owned()
}

#[cfg(unix)]
fn close_on_exec(fd: &Held, close: bool) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let fd = fd.as_raw_fd();
    // SAFETY: plain fcntl calls on a descriptor this process owns.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags == -1 {
            return Err(io::Error::last_os_error());
        }
        let flags = if close {
            flags | libc::FD_CLOEXEC
        } else {
            flags & !libc::FD_CLOEXEC
        };
        if libc::fcntl(fd, libc::F_SETFD, flags) == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// A map serialized as a list of pairs: JSON keys are strings, and an
/// adapter's state keys some maps by tuples or enums.
pub(crate) mod pairs {
    use std::collections::HashMap;
    use std::hash::Hash;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(crate) fn serialize<K: Serialize, V: Serialize, S: Serializer>(
        map: &HashMap<K, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(map.iter())
    }

    pub(crate) fn deserialize<'de, K, V, D>(deserializer: D) -> Result<HashMap<K, V>, D::Error>
    where
        K: Deserialize<'de> + Eq + Hash,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Ok(Vec::<(K, V)>::deserialize(deserializer)?.into_iter().collect())
    }
}

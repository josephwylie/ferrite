//! Keeping this computer awake while its agents work (ADR 0025): one hold
//! on the system's idle sleep, taken while [`Server::at_work`] and let go
//! [`GRACE`] after. The screen may still turn off, and closing a laptop's
//! lid still sleeps it.

use std::io;
use std::time::{Duration, Instant};

use super::Server;

/// How long the hold outlasts the work, so a computer long idle does not
/// sleep between one turn and the next.
pub(super) const GRACE: Duration = Duration::from_secs(60);
/// How long to wait after the system first refuses the hold, doubled each
/// time after to [`RETRY_MOST`]: a Linux with no logind always refuses.
pub(super) const RETRY: Duration = Duration::from_secs(5);
const RETRY_MOST: Duration = Duration::from_secs(10 * 60);

/// The system's word that it stays awake, until this is dropped or the
/// process ends, however it ends.
pub(super) trait Hold {
    /// Whether the system still keeps to it.
    fn stands(&mut self) -> bool;
}

pub(super) type Take = dyn Fn() -> io::Result<Box<dyn Hold>>;

pub(super) struct KeepAwake {
    /// The operator's setting.
    pub on: bool,
    /// [`GRACE`], or a test's.
    pub grace: Duration,
    take: Box<Take>,
    held: Option<Box<dyn Hold>>,
    worked_at: Option<Instant>,
    refused: Option<Refused>,
}

struct Refused {
    at: Instant,
    wait: Duration,
}

impl Server {
    /// Whether anything goes on here with nobody needed: an agent at work,
    /// a Subagent hosted for another machine, or a PR watch whose checks
    /// run.
    pub(super) fn at_work(&self) -> bool {
        self.engine.agents_at_work() || self.subagents.hosted_at_work() || self.awaits_checks()
    }
}

impl KeepAwake {
    pub fn new(take: Box<Take>) -> Self {
        Self {
            on: true,
            grace: GRACE,
            take,
            held: None,
            worked_at: None,
            refused: None,
        }
    }

    /// Hold the computer awake, or let it go, as `working` now asks.
    pub fn step(&mut self, working: bool) {
        let now = ferrite_core::clock::instant();
        if working {
            self.worked_at = Some(now);
        }
        let wanted = self.on
            && self
                .worked_at
                .is_some_and(|at| now.saturating_duration_since(at) < self.grace);
        if !wanted {
            self.let_go();
            return;
        }
        if let Some(held) = &mut self.held {
            if held.stands() {
                return;
            }
            self.held = None;
            self.refuse(now, "the system ended the hold");
        }
        if self
            .refused
            .as_ref()
            .is_some_and(|refused| now.saturating_duration_since(refused.at) < refused.wait)
        {
            return;
        }
        match (self.take)() {
            Ok(held) => {
                self.held = Some(held);
                ferrite_core::log!("server: keeping the computer awake while agents work");
            }
            Err(error) => self.refuse(now, &error.to_string()),
        }
    }

    /// Let the computer sleep again. A restart does before its successor
    /// takes over, which holds it for itself: a process that `exec`s would
    /// otherwise leave the old hold standing beside the new one.
    pub fn let_go(&mut self) {
        self.refused = None;
        if self.held.take().is_some() {
            ferrite_core::log!("server: the computer may sleep again");
        }
    }

    fn refuse(&mut self, at: Instant, why: &str) {
        let wait = match &self.refused {
            Some(refused) => (refused.wait * 2).min(RETRY_MOST),
            None => {
                ferrite_core::log!("server: cannot keep the computer awake: {why}");
                RETRY
            }
        };
        self.refused = Some(Refused { at, wait });
    }
}

pub(super) use system::take;

#[cfg(unix)]
mod system {
    use super::{io, Hold};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
    use std::thread;

    /// A process that holds the computer awake, started on a thread of its
    /// own: a start reads the disk, and the pump asks for it.
    struct Holder {
        starting: Receiver<io::Result<Child>>,
        child: Option<Child>,
    }

    impl Hold for Holder {
        fn stands(&mut self) -> bool {
            if self.child.is_none() {
                match self.starting.try_recv() {
                    Ok(Ok(child)) => self.child = Some(child),
                    Ok(Err(error)) => {
                        ferrite_core::log!("server: what keeps the computer awake did not start: {error}");
                        return false;
                    }
                    Err(TryRecvError::Empty) => return true,
                    Err(TryRecvError::Disconnected) => return false,
                }
            }
            self.child.as_mut().is_some_and(|child| matches!(child.try_wait(), Ok(None)))
        }
    }

    impl Drop for Holder {
        fn drop(&mut self) {
            if let Some(child) = self.child.take() {
                return end(child);
            }
            let (_, none) = sync_channel(0);
            let starting = std::mem::replace(&mut self.starting, none);
            // Started already, it ends before this returns: a restart may be
            // about to `exec`, which ends every thread.
            match starting.try_recv() {
                Ok(Ok(child)) => end(child),
                Err(TryRecvError::Empty) => {
                    thread::spawn(move || {
                        if let Ok(Ok(child)) = starting.recv() {
                            end(child);
                        }
                    });
                }
                _ => {}
            }
        }
    }

    fn end(mut child: Child) {
        let _ = child.kill();
        let _ = child.wait();
    }

    pub(crate) fn take() -> io::Result<Box<dyn Hold>> {
        let (started, starting) = sync_channel(1);
        thread::Builder::new().name("ferrite-keep-awake".into()).spawn(move || {
            ferrite_core::disk::pump::waits();
            let _ = started.send(holder().stdout(Stdio::null()).stderr(Stdio::null()).spawn());
        })?;
        Ok(Box::new(Holder { starting, child: None }))
    }

    /// Ends with this process, by its pid.
    #[cfg(target_os = "macos")]
    fn holder() -> Command {
        let mut command = Command::new("/usr/bin/caffeinate");
        command
            .args(["-i", "-w", &std::process::id().to_string()])
            .stdin(Stdio::null());
        command
    }

    /// Ends with this process, by its pipe: `cat` reads until it closes.
    #[cfg(not(target_os = "macos"))]
    fn holder() -> Command {
        let mut command = Command::new("systemd-inhibit");
        command
            .args([
                "--what=sleep",
                "--who=Ferrite",
                "--why=Agents are working",
                "--mode=block",
                "cat",
            ])
            .stdin(Stdio::piped());
        command
    }
}

#[cfg(windows)]
mod system {
    use super::{io, Hold};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Power::{
        PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
    };
    use windows_sys::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
    use windows_sys::Win32::System::Threading::{
        POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
    };

    /// A power request, which ends as its handle closes.
    struct Request(#[allow(dead_code)] OwnedHandle);

    impl Hold for Request {
        fn stands(&mut self) -> bool {
            true
        }
    }

    pub(crate) fn take() -> io::Result<Box<dyn Hold>> {
        let mut why: Vec<u16> = "Agents are working\0".encode_utf16().collect();
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: why.as_mut_ptr(),
            },
        };
        // SAFETY: a version-0 context whose NUL-terminated reason outlives
        // the call, and a handle checked before it is owned.
        unsafe {
            let handle = PowerCreateRequest(&context);
            if handle == INVALID_HANDLE_VALUE || handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let request = OwnedHandle::from_raw_handle(handle);
            if PowerSetRequest(request.as_raw_handle(), PowerRequestSystemRequired) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Box::new(Request(request)))
        }
    }
}

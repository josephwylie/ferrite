//! How long threads ran on a CPU, in milliseconds: what of a wait was work.
//! Everything is NaN elsewhere than on Windows.

/// How long the calling thread ran.
pub fn own_ms() -> f64 {
    #[cfg(windows)]
    // SAFETY: the pseudo-handle is the calling thread's, always valid here.
    return unsafe { times(windows_sys::Win32::System::Threading::GetCurrentThread()) };
    #[cfg(not(windows))]
    f64::NAN
}

pub use process::Load;

#[cfg(windows)]
use process::times;

#[cfg(not(windows))]
mod process {
    pub struct Load;

    impl Load {
        pub fn of(_process: u32) -> Self {
            Self
        }

        pub fn busiest_ms(self) -> f64 {
            f64::NAN
        }
    }
}

#[cfg(windows)]
mod process {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread::JoinHandle;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{
        CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::{
        GetThreadTimes, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
    };

    /// How far apart a process's threads are looked at. One that ended since
    /// the last look had at most that much more.
    const LOOK: Duration = Duration::from_millis(10);

    /// The threads of a process from now on, those that end meanwhile too.
    pub struct Load {
        over: Arc<AtomicBool>,
        busiest: JoinHandle<f64>,
    }

    impl Load {
        pub fn of(process: u32) -> Self {
            let over = Arc::new(AtomicBool::new(false));
            let done = over.clone();
            let before = threads(process);
            let busiest = std::thread::spawn(move || {
                let mut ran: HashMap<u32, f64> = HashMap::new();
                while !done.load(Ordering::Relaxed) {
                    for (thread, ms) in threads(process) {
                        ran.insert(thread, ms - before.get(&thread).copied().unwrap_or(0.0));
                    }
                    std::thread::sleep(LOOK);
                }
                ran.into_values().fold(0.0, f64::max)
            });
            Self { over, busiest }
        }

        /// How long the one that ran longest did, until now.
        pub fn busiest_ms(self) -> f64 {
            self.over.store(true, Ordering::Relaxed);
            self.busiest.join().expect("it looks on")
        }
    }

    /// How long each thread of `process` ran so far.
    fn threads(process: u32) -> HashMap<u32, f64> {
        let mut found = HashMap::new();
        // SAFETY: the entry says its own size, and every handle is closed.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return found;
            }
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut more = Thread32First(snapshot, &mut entry);
            while more != 0 {
                if entry.th32OwnerProcessID == process {
                    let thread = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, entry.th32ThreadID);
                    if !thread.is_null() {
                        found.insert(entry.th32ThreadID, times(thread));
                        CloseHandle(thread);
                    }
                }
                more = Thread32Next(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
        }
        found
    }

    /// # Safety
    /// `thread` is a thread's handle that may be asked about it.
    pub unsafe fn times(thread: HANDLE) -> f64 {
        let mut times: [FILETIME; 4] = std::mem::zeroed();
        let [made, ended, kernel, user] = &mut times;
        if GetThreadTimes(thread, made, ended, kernel, user) == 0 {
            return f64::NAN;
        }
        let ticks = |time: &FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
        (ticks(kernel) + ticks(user)) as f64 / 10_000.0
    }
}

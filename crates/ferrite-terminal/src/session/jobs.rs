//! What a shell runs beside itself: the programs that end with it. Read
//! once, when the terminal is about to close.

/// The names of the programs `shell` started that still run.
#[cfg(windows)]
pub(super) fn of(shell: u32) -> Vec<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut names = Vec::new();
    // SAFETY: the snapshot is checked before it is read and closed after;
    // `dwSize` is set before the walk, as Toolhelp requires.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return names;
        }
        let began = created(shell);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            if entry.th32ParentProcessID == shell {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(entry.szExeFile.len());
                let image = String::from_utf16_lossy(&entry.szExeFile[..end]);
                // A console's own host is no program of the operator's. A
                // process older than the shell is the child of one that had
                // this id before it.
                let host = image.eq_ignore_ascii_case("conhost.exe");
                if !host && created(entry.th32ProcessID) >= began {
                    names.push(program(&image).to_string());
                }
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    names
}

/// A program's name from its image's, whose case is the disk's (`PING.EXE`).
#[cfg(windows)]
fn program(image: &str) -> &str {
    let stem = image.len().saturating_sub(4);
    match image.get(stem..) {
        Some(end) if end.eq_ignore_ascii_case(".exe") => &image[..stem],
        _ => image,
    }
}

/// When a process started, or `None` for one that is gone or not ours to
/// ask about.
#[cfg(windows)]
fn created(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: the handle is checked before use and closed after.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut times = [FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        }; 4];
        let [began, exited, kernel, user] = &mut times;
        let read = GetProcessTimes(process, began, exited, kernel, user) != 0;
        CloseHandle(process);
        read.then(|| (u64::from(began.dwHighDateTime) << 32) | u64::from(began.dwLowDateTime))
    }
}

/// The names of the jobs of `shell`, which leads the session on `terminal`:
/// the one in the foreground and those it put behind. A child still in the
/// shell's own process group is a helper of its prompt, not a job.
#[cfg(unix)]
pub(super) fn of(shell: libc::pid_t, terminal: std::os::fd::RawFd) -> Vec<String> {
    let mut names: Vec<String> = children(shell)
        .into_iter()
        .filter(|child| unsafe { libc::getpgid(*child) } != shell)
        .map(name)
        .collect();
    // A job whose leader has gone runs on in the foreground.
    let foreground = unsafe { libc::tcgetpgrp(terminal) };
    if names.is_empty() && foreground > 0 && foreground != shell {
        names.push(name(foreground));
    }
    names
}

#[cfg(unix)]
fn name(pid: libc::pid_t) -> String {
    process_name(pid)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "A program".into())
}

#[cfg(target_os = "macos")]
fn children(parent: libc::pid_t) -> Vec<libc::pid_t> {
    let mut pids = vec![0 as libc::pid_t; 1024];
    let size = std::mem::size_of_val(pids.as_slice()) as libc::c_int;
    let count = unsafe { libc::proc_listchildpids(parent, pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(count).unwrap_or(0));
    pids
}

#[cfg(target_os = "macos")]
fn process_name(pid: libc::pid_t) -> Option<String> {
    let mut name = [0u8; 256];
    let length = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
    let length = usize::try_from(length).ok()?;
    Some(String::from_utf8_lossy(&name[..length]).into_owned())
}

#[cfg(target_os = "linux")]
fn children(parent: libc::pid_t) -> Vec<libc::pid_t> {
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    processes
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .filter(|pid: &libc::pid_t| {
            // The parent follows the state, which follows the name in
            // brackets, and a name may hold brackets and spaces itself.
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(')').and_then(|(_, rest)| {
                    rest.split_whitespace().nth(1)?.parse::<libc::pid_t>().ok()
                }) == Some(parent)
            })
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn process_name(pid: libc::pid_t) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|name| name.trim_end().to_string())
}

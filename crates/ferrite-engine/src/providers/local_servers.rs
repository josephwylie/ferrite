//! The servers a Thread's agent has listening on this computer: the
//! listening sockets of whatever its Session's CLI started. What it
//! started is known by the Session's job on Windows, which every
//! descendant is in, and elsewhere by the caller's context each inherits
//! (`api::caller_environment`): both hold once the shell that started a
//! server has ended.

use std::collections::BTreeMap;
use std::io;
#[cfg(not(windows))]
use std::path::PathBuf;

use ferrite_core::local_server::LocalServer;
#[cfg(not(windows))]
use ferrite_core::ThreadId;

use super::listeners::listeners;

/// Which processes are a Thread's: read off the Thread, then asked away
/// from it (`servers`).
pub struct Owner {
    /// The CLI itself, whose own sockets are none of the agent's servers.
    pub(crate) cli: Option<u32>,
    #[cfg(windows)]
    pub(crate) job: Option<std::os::windows::io::OwnedHandle>,
    #[cfg(not(windows))]
    pub(crate) thread: ThreadId,
    /// Where this Server's agents reach it: another Ferrite on this
    /// computer has Threads of the same ids.
    #[cfg(not(windows))]
    pub(crate) socket: PathBuf,
}

impl Owner {
    /// Its servers this computer's loopback reaches, by port.
    pub fn servers(&self) -> io::Result<Vec<LocalServer>> {
        let mut servers = BTreeMap::new();
        for (port, process) in self.listening()? {
            servers.entry(port).or_insert(LocalServer { port, process });
        }
        Ok(servers.into_values().collect())
    }

    /// Each port its processes listen on, with the process's name.
    #[cfg(windows)]
    fn listening(&self) -> io::Result<Vec<(u16, String)>> {
        let Some(job) = &self.job else {
            return Ok(Vec::new());
        };
        Ok(listeners()?
            .into_iter()
            .filter(|listener| listener.here() && Some(listener.pid) != self.cli)
            .filter_map(|listener| Some((listener.at.port(), member(job, listener.pid)?)))
            .collect())
    }

    #[cfg(target_os = "linux")]
    fn listening(&self) -> io::Result<Vec<(u16, String)>> {
        ferrite_core::disk::pump::waits();
        let ports: BTreeMap<u64, u16> = listeners()?
            .into_iter()
            .filter(|listener| listener.here())
            .map(|listener| (listener.inode, listener.at.port()))
            .collect();
        let mut listening = Vec::new();
        for process in std::fs::read_dir("/proc")?.flatten() {
            let Some(pid) = process.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
                continue;
            };
            let at = process.path();
            // Another user's cannot be read, and is no agent's here.
            let Ok(environment) = std::fs::read(at.join("environ")) else {
                continue;
            };
            if Some(pid) == self.cli || !self.marked(&String::from_utf8_lossy(&environment), '\0') {
                continue;
            }
            let Ok(open) = std::fs::read_dir(at.join("fd")) else {
                continue;
            };
            let held = open.flatten().filter_map(|open| {
                let link = std::fs::read_link(open.path()).ok()?;
                let inode = link.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok()?;
                ports.get(&inode).copied()
            });
            let name = std::fs::read_to_string(at.join("comm")).unwrap_or_default();
            listening.extend(held.map(|port| (port, name.trim_end().to_string())));
        }
        Ok(listening)
    }

    #[cfg(target_os = "macos")]
    fn listening(&self) -> io::Result<Vec<(u16, String)>> {
        ferrite_core::disk::pump::waits();
        use ferrite_core::spawn::NoConsoleWindow as _;
        let mut held: BTreeMap<u32, Vec<u16>> = BTreeMap::new();
        for listener in listeners()? {
            if listener.here() && Some(listener.pid) != self.cli {
                held.entry(listener.pid).or_default().push(listener.at.port());
            }
        }
        if held.is_empty() {
            return Ok(Vec::new());
        }
        let pids: Vec<String> = held.keys().map(u32::to_string).collect();
        let mut ps = std::process::Command::new("/bin/ps");
        // `-E`: each command with its environment after it.
        ps.args(["-E", "-ww", "-o", "pid=,ucomm=,command=", "-p", &pids.join(",")]).no_console_window();
        let listed = ps.output()?.stdout;
        Ok(String::from_utf8_lossy(&listed)
            .lines()
            .filter(|line| self.marked(line, ' '))
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let ports = held.get(&fields.next()?.parse().ok()?)?;
                let name = fields.next()?.to_string();
                Some(ports.iter().map(move |port| (*port, name.clone())))
            })
            .flatten()
            .collect())
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    fn listening(&self) -> io::Result<Vec<(u16, String)>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "this system's processes are not read"))
    }

    /// Whether `environment`, its variables parted by `between`, is that of
    /// something this Thread's agent started.
    #[cfg(not(windows))]
    fn marked(&self, environment: &str, between: char) -> bool {
        let environment = format!("{between}{environment}{between}");
        let has = |name: &str, value: &str| environment.contains(&format!("{between}{name}={value}{between}"));
        has("FERRITE_THREAD_ID", &self.thread.to_string()) && has("FERRITE_SOCKET", &self.socket.to_string_lossy())
    }
}

/// The name of process `pid`, when it is in `job`.
#[cfg(windows)]
fn member(job: &std::os::windows::io::OwnedHandle, pid: u32) -> Option<String> {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: plain calls on a handle that is null-checked, then owned, and
    // on a buffer whose length `length` says.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let process = OwnedHandle::from_raw_handle(process);
        let mut inside = 0;
        if IsProcessInJob(process.as_raw_handle(), job.as_raw_handle(), &mut inside) == 0 || inside == 0 {
            return None;
        }
        let mut path = [0u16; 1024];
        let mut length = path.len() as u32;
        if QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut length) == 0 {
            return Some(String::new());
        }
        let path = std::path::PathBuf::from(String::from_utf16_lossy(&path[..length as usize]));
        Some(path.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Read as _};
    use std::process::{Command, Stdio};

    use ferrite_core::ThreadId;

    use super::super::process::Process;
    use super::*;

    const LISTENS: &str = "FERRITE_LOCAL_SERVER_CHILD";

    fn owner(process: &Process, thread: u64) -> Owner {
        #[cfg(windows)]
        let _ = thread;
        #[cfg(not(windows))]
        let _ = process;
        Owner {
            cli: None,
            #[cfg(windows)]
            job: process.own_job(),
            #[cfg(not(windows))]
            thread: ThreadId::new(thread),
            #[cfg(not(windows))]
            socket: "/ferrite test/api.sock".into(),
        }
    }

    /// What an agent started and listens is its Thread's, by its port and
    /// name; the same is no other Thread's, nor is this process's own.
    #[test]
    fn a_threads_servers_are_what_its_agent_started() {
        let start = |thread: u64| {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "providers::local_servers::tests::a_child_that_listens", "--nocapture"])
                .env(LISTENS, "1")
                .env("FERRITE_THREAD_ID", ThreadId::new(thread).to_string())
                .env("FERRITE_SOCKET", "/ferrite test/api.sock")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            let (process, (stdin, stdout, _)) = Process::tree(command).unwrap();
            let port: u16 = BufReader::new(stdout.unwrap())
                .lines()
                .find_map(|line| line.unwrap().rsplit_once("listens on ")?.1.parse().ok())
                .expect("it says its port");
            (process, stdin, port)
        };
        let _mine = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (first, _first_in, at_first) = start(7);
        let (second, _second_in, at_second) = start(8);
        for (process, thread, port) in [(&first, 7, at_first), (&second, 8, at_second)] {
            let servers = owner(process, thread).servers().unwrap();
            assert_eq!(servers.iter().map(|server| server.port).collect::<Vec<_>>(), [port]);
            assert!(servers[0].process.starts_with("ferrite"), "{servers:?}");
        }
    }

    /// Not a test of its own: the child of the one above.
    #[test]
    fn a_child_that_listens() {
        if std::env::var_os(LISTENS).is_none() {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        println!("\nlistens on {}", listener.local_addr().unwrap().port());
        // Until the test that started it lets go.
        let _ = std::io::stdin().read(&mut [0]);
    }
}

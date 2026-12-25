//! Spawning children: without flashing a console window, and, for the
//! provider CLIs, without the identity of whatever launched Ferrite and a
//! class below the Server's (ADR 0034).

use std::cell::Cell;
use std::ffi::OsStr;
use std::io;
use std::path::PathBuf;
use std::process::{Child, Command};

/// `CREATE_NO_WINDOW`: the child gets no console of its own.
///
/// Every provider and tool child here talks over piped stdio, never a
/// terminal — but a GUI process spawning a console program (or, for the
/// npm `.cmd` shims, the `cmd.exe` std runs them through) makes Windows
/// allocate a console window for it, which flashes over the cockpit.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Suppress the console window a spawned child would otherwise get.
///
/// A no-op off Windows, so call sites stay free of `cfg`.
pub trait NoConsoleWindow {
    fn no_console_window(&mut self) -> &mut Self;
}

impl NoConsoleWindow for Command {
    fn no_console_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(CREATE_NO_WINDOW);
        }
        self
    }
}

/// Make `command`'s child outlive this process: a session of its own on
/// Unix, so the hangup when the session that started this process ends
/// (`ferrited bridge`'s ssh session, ADR 0026) never reaches it; on
/// Windows, out of this process's job, in a process group of its own and
/// with no console.
pub fn detach(command: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe, and nothing else runs
        // between fork and exec.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        command.creation_flags(DETACHED | CREATE_BREAKAWAY_FROM_JOB);
    }
    command
}

/// Spawn a `detach`ed `command`. A job this process cannot leave
/// (Windows) keeps the child in it: it then lives as long as this process
/// would have.
pub fn spawn_detached(command: &mut Command) -> io::Result<Child> {
    crate::disk::pump::waits();
    #[cfg(windows)]
    match command.spawn() {
        Err(error) if refused_by_job(&error) => {
            use std::os::windows::process::CommandExt;
            crate::log!("a detached child starts inside this process's job");
            command.creation_flags(DETACHED);
        }
        spawned => return spawned,
    }
    command.spawn()
}

/// `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`.
#[cfg(windows)]
const DETACHED: u32 = 0x0000_0008 | 0x0000_0200 | 0x0800_0000;

/// Whether `error` is a job's refusal to let this process's child leave
/// it: access denied while this process is in a job. Any other denial is
/// denied again without the flag, so it is never hidden.
#[cfg(windows)]
fn refused_by_job(error: &io::Error) -> bool {
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    const ERROR_ACCESS_DENIED: i32 = 5;
    let mut in_job = 0;
    // SAFETY: the pseudo-handle of this process needs no closing, a null
    // job asks of any job, and `in_job` outlives the call.
    error.raw_os_error() == Some(ERROR_ACCESS_DENIED)
        && unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) } != 0
        && in_job != 0
}

/// `BELOW_NORMAL_PRIORITY_CLASS`: the class a child of a below-normal
/// process inherits, so the agent's whole tree runs at it.
#[cfg(windows)]
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

/// How much nicer than the Server an agent runs on Linux: about a tenth of
/// the CPU against it under contention, all of it when nothing contends.
#[cfg(target_os = "linux")]
const AGENT_NICE: i32 = 10;

/// A child that does the agents' work: a Session's CLI, or one the Server
/// runs on their behalf (titles, command lists, the model catalog). It and
/// everything it starts — the agent's builds, tests and engines — run a
/// class below the Server, so the window's acts, which wait on the
/// Server's pump, win the CPU when the machine is full, and the agents
/// still have all of it when nothing else wants it (ADR 0034). The
/// environment is the agents' (`AgentEnvironment`) and, on Windows, there
/// is no console window.
///
/// On macOS the program runs through `taskpolicy -c utility`: a QoS clamp
/// can only be set by `posix_spawn`, which `Command` offers no hook into,
/// and `taskpolicy` execs the program in place, so the child's pid, pipes
/// and exit status are the program's own.
pub fn agent(program: impl AsRef<OsStr>) -> Command {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("/usr/sbin/taskpolicy");
        command.args(["-c", "utility"]).arg(program);
        command
    };
    #[cfg(not(target_os = "macos"))]
    let mut command = Command::new(program);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: nice is a single system call, and nothing else runs
        // between fork and exec. A nice that fails leaves the agent at the
        // Server's class, which is how it ran before.
        unsafe {
            command.pre_exec(|| {
                libc::nice(AGENT_NICE);
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    command.agent_environment();
    command
}

/// Run the calling thread as one the operator waits on: the Server's pump
/// and the threads that carry a window's commands to it and its replies
/// back, and the reads it answers a window with off the pump. The
/// counterpart of `agent`: what the agents start runs below, so
/// this wins the CPU when the machine is full (ADR 0034). Best effort; a
/// thread left where it was runs as it did before.
///
/// A new thread does not inherit its creator's class on macOS, so each
/// such thread asks for it itself. USER_INITIATED, not USER_INTERACTIVE:
/// the pump's work is a reply the operator waits for, sometimes seconds
/// of it, not a frame; and XNU gives a process with no UI role the same
/// priority for both.
///
/// On Windows the thread also opts out of power throttling. Left to its own
/// heuristics, Windows moves a process with no window to the efficiency
/// cores within seconds of its start, even with the fast ones free, and
/// these threads then take about half as long again.
pub fn serve_the_operator() {
    #[cfg(target_os = "macos")]
    // SAFETY: the call takes plain values and affects only this thread.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0);
    }
    #[cfg(windows)]
    // SAFETY: GetCurrentThread's pseudo-handle is always valid here.
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadInformation, SetThreadPriority, ThreadPowerThrottling,
            THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY_ABOVE_NORMAL,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        // Controlled and not set: never throttled, rather than Windows' choice.
        let unthrottled = THREAD_POWER_THROTTLING_STATE {
            Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        SetThreadInformation(
            GetCurrentThread(),
            ThreadPowerThrottling,
            std::ptr::from_ref(&unthrottled).cast(),
            size_of_val(&unthrottled) as u32,
        );
    }
}

thread_local! {
    static GIVES_WAY: Cell<bool> = const { Cell::new(false) };
}

/// Whether the calling thread is `giving_way`.
pub fn gives_way() -> bool {
    GIVES_WAY.get()
}

/// Do `work`, which nobody waits for, in the time that all else leaves. It must
/// take no lock that somebody waits for: on a full machine this thread may not
/// run for seconds, whoever waits. Linux lets no thread raise itself again, so
/// there it stays the nicer one, which still has a share of a full machine.
pub fn giving_way<T>(work: impl FnOnce() -> T) -> T {
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            GIVES_WAY.set(false);
            lower(false);
        }
    }
    GIVES_WAY.set(true);
    lower(true);
    let _back = Back;
    work()
}

/// Run the calling thread below all else, or as any other.
fn lower(low: bool) {
    #[cfg(target_os = "macos")]
    // SAFETY: the call takes plain values and affects only this thread.
    unsafe {
        let class = if low { libc::qos_class_t::QOS_CLASS_UTILITY } else { libc::qos_class_t::QOS_CLASS_DEFAULT };
        libc::pthread_set_qos_class_self_np(class, 0);
    }
    #[cfg(target_os = "linux")]
    if low {
        // SAFETY: as above. Linux has 0 mean this thread, not its process.
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
        }
    }
    #[cfg(windows)]
    // SAFETY: GetCurrentThread's pseudo-handle is always valid here.
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST, THREAD_PRIORITY_NORMAL,
        };
        let priority = if low { THREAD_PRIORITY_LOWEST } else { THREAD_PRIORITY_NORMAL };
        SetThreadPriority(GetCurrentThread(), priority);
    }
}

/// Markers a Ferrite started from inside an agent or a terminal inherits
/// and must not hand on: they say "you are a child of that agent Session"
/// or "you are in that terminal pane", and a Session Ferrite starts is
/// neither. A Claude CLI that sees `CLAUDECODE` believes it is nested in
/// another Claude Code; a Codex that sees its sandbox markers believes it
/// is already sandboxed. The operator's own configuration (`CLAUDE_CODE_USE_BEDROCK`,
/// `CODEX_HOME`, …) is not a marker and passes through.
const INHERITED_MARKERS: &[&str] = &[
    // Claude Code's Session identity.
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SSE_PORT",
    // Codex's.
    "CODEX_THREAD_ID",
    "CODEX_SANDBOX",
    "CODEX_SANDBOX_NETWORK_DISABLED",
    // The host terminal's pane, tab and multiplexer.
    "TERM_SESSION_ID",
    "ITERM_SESSION_ID",
    "LC_TERMINAL",
    "LC_TERMINAL_VERSION",
    "WEZTERM_PANE",
    "KITTY_WINDOW_ID",
    "WT_SESSION",
    "TMUX",
    "TMUX_PANE",
    "STY",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID",
    // A Ferrite's own caller context (`api::caller_environment`): the
    // Thread a Ferrite started from inside an agent is not this one's.
    "FERRITE_THREAD_ID",
    "FERRITE_SOCKET",
    "FERRITE_BIN",
];

/// The environment of a provider CLI Ferrite starts: the inherited
/// markers removed, and the host named as Ferrite in their place.
pub trait AgentEnvironment {
    fn agent_environment(&mut self) -> &mut Self;
}

impl AgentEnvironment for Command {
    fn agent_environment(&mut self) -> &mut Self {
        for marker in INHERITED_MARKERS {
            self.env_remove(marker);
        }
        self.env("TERM_PROGRAM", "ferrite")
            .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"))
    }
}

/// The program `Command::new` should exec for a configured CLI name.
///
/// npm installs the provider CLIs as `claude.cmd` / `codex.cmd` shims on
/// Windows, and CreateProcess resolves a bare name against `.exe` only — so
/// every npm install would report its CLI missing. A bare name with no
/// `.exe` on PATH but a `.cmd`/`.bat` shim becomes the shim's full path,
/// which std (1.77+) runs through cmd.exe with escaped arguments. Anything
/// with a separator or an extension — the test harness's stub paths
/// included — passes through untouched, as does every name off Windows.
pub fn spawnable_program(program: &str) -> String {
    if cfg!(windows) {
        if let Some(shim) = cmd_shim(program, std::env::var_os("PATH").as_deref()) {
            return shim.to_string_lossy().into_owned();
        }
    }
    program.to_string()
}

/// The shim a bare `program` resolves to on this PATH: directories in
/// order, and within one, `.exe` (which needs no help) before `.cmd` and
/// `.bat`. Compiled everywhere so the walk is testable off Windows.
fn cmd_shim(program: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    crate::disk::pump::waits();
    if program.contains(['/', '\\']) || program.contains('.') {
        return None;
    }
    for dir in std::env::split_paths(path?) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if dir.join(format!("{program}.exe")).is_file() {
            return None;
        }
        for extension in ["cmd", "bat"] {
            let shim = dir.join(format!("{program}.{extension}"));
            if shim.is_file() {
                return Some(shim);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::fs;
    use std::path::Path;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ferrite-shim-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn path_of(dirs: &[&Path]) -> std::ffi::OsString {
        std::env::join_paths(dirs.iter().copied()).unwrap()
    }

    #[test]
    fn a_bare_name_with_only_a_cmd_shim_resolves_to_the_shim() {
        let dir = scratch("cmd-only");
        let shim = dir.join("claude.cmd");
        fs::write(&shim, "").unwrap();
        let path = path_of(&[&dir]);
        assert_eq!(cmd_shim("claude", Some(&path)), Some(shim));
    }

    #[test]
    fn an_exe_on_path_needs_no_help() {
        let dir = scratch("exe-first");
        fs::write(dir.join("claude.exe"), "").unwrap();
        fs::write(dir.join("claude.cmd"), "").unwrap();
        let path = path_of(&[&dir]);
        assert_eq!(cmd_shim("claude", Some(&path)), None);
    }

    #[test]
    fn earlier_path_directories_win() {
        let first = scratch("order-first");
        let second = scratch("order-second");
        fs::write(first.join("claude.cmd"), "").unwrap();
        fs::write(second.join("claude.exe"), "").unwrap();
        let path = path_of(&[&first, &second]);
        assert_eq!(
            cmd_shim("claude", Some(&path)),
            Some(first.join("claude.cmd"))
        );
    }

    /// A separator or an extension is the operator's own choice of program;
    /// it must reach `Command::new` untouched — the stub-CLI harness spawns
    /// by absolute path through exactly this door.
    #[test]
    fn paths_and_extensions_pass_through() {
        let dir = scratch("explicit");
        fs::write(dir.join("claude.cmd"), "").unwrap();
        let path = path_of(&[&dir]);
        for explicit in ["./claude", "tools\\claude", "claude.cmd"] {
            assert_eq!(cmd_shim(explicit, Some(&path)), None, "{explicit}");
        }
    }

    #[test]
    fn nothing_found_stays_a_bare_name() {
        let dir = scratch("empty");
        let path = path_of(&[&dir]);
        assert_eq!(cmd_shim("claude", Some(&path)), None);
        assert_eq!(cmd_shim("claude", None), None);
    }

    #[test]
    fn an_agent_child_loses_inherited_markers_and_keeps_configuration() {
        let mut command = Command::new("claude");
        command
            .env("CLAUDECODE", "1")
            .env("CODEX_THREAD_ID", "outer")
            .env("ITERM_SESSION_ID", "w0t0p0")
            .env("TERM_PROGRAM", "iTerm.app")
            .env("CLAUDE_CODE_USE_BEDROCK", "1");

        command.agent_environment();

        let env: Vec<(&OsStr, Option<&OsStr>)> = command.get_envs().collect();
        for marker in ["CLAUDECODE", "CODEX_THREAD_ID", "ITERM_SESSION_ID"] {
            assert!(
                env.contains(&(OsStr::new(marker), None)),
                "{marker} is removed"
            );
        }
        assert!(env.contains(&(OsStr::new("TERM_PROGRAM"), Some(OsStr::new("ferrite")))));
        assert!(env.contains(&(OsStr::new("CLAUDE_CODE_USE_BEDROCK"), Some(OsStr::new("1")))));
    }

    /// What a process the agent's own child starts reports about its class:
    /// the agent's builds and tests are its grandchildren.
    fn grandchild_class(report: &str) -> String {
        #[cfg(unix)]
        let mut command = agent("/bin/sh");
        #[cfg(unix)]
        command.args(["-c", &format!("/bin/sh -c '{report}'")]);
        #[cfg(windows)]
        let mut command = agent("powershell");
        #[cfg(windows)]
        command.args([
            "-NoProfile",
            "-Command",
            &format!("powershell -NoProfile -Command '{report}'"),
        ]);
        let output = command.output().expect("the agent child runs");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// UTILITY's ceiling: a process under the clamp cannot be scheduled above
    /// it, whatever it asks for (XNU's `thread_qos_policy_params`).
    #[cfg(target_os = "macos")]
    #[test]
    fn an_agents_descendants_run_clamped_to_utility() {
        let priority: u32 = grandchild_class("ps -o pri= -p $$").parse().unwrap();
        assert!(priority <= 20, "priority {priority}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_agents_descendants_run_niced_below_the_server() {
        let ours = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        let theirs: i32 = grandchild_class("nice").parse().unwrap();
        assert_eq!(theirs, (ours + AGENT_NICE).min(19));
    }

    #[cfg(windows)]
    #[test]
    fn an_agents_descendants_run_below_normal() {
        assert_eq!(
            grandchild_class("(Get-Process -Id $PID).PriorityClass"),
            "BelowNormal"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_thread_that_serves_the_operator_is_never_throttled() {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, GetThreadInformation, ThreadPowerThrottling,
            THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            THREAD_POWER_THROTTLING_STATE,
        };
        let throttling = || {
            let mut state = THREAD_POWER_THROTTLING_STATE {
                Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: 0,
                StateMask: 0,
            };
            // SAFETY: the thread's own pseudo-handle, and `state` outlives the call.
            let read = unsafe {
                GetThreadInformation(
                    GetCurrentThread(),
                    ThreadPowerThrottling,
                    std::ptr::from_mut(&mut state).cast(),
                    size_of_val(&state) as u32,
                )
            };
            assert_ne!(read, 0, "{}", io::Error::last_os_error());
            (state.ControlMask, state.StateMask)
        };
        std::thread::spawn(move || {
            assert_eq!(throttling(), (0, 0), "Windows chooses at first");
            serve_the_operator();
            assert_eq!(throttling(), (THREAD_POWER_THROTTLING_EXECUTION_SPEED, 0));
        })
        .join()
        .unwrap();
    }
}

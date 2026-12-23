//! One shell: `alacritty_terminal`'s emulator (`Term`) fed by its PTY event
//! loop on a thread of its own, with no window attached. The user's login
//! shell starts in the Thread's folder (the PTY's default shell on this
//! platform is the user's, as a login shell). Its events — new output, a
//! title, the shell's end — come out of `take_events`. Dropping the
//! session shuts the loop down, which ends the shell.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;
#[cfg(windows)]
use std::os::windows::io::BorrowedHandle;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg, State};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty;
#[cfg(windows)]
use ferrite_core::job::Job;
use std::sync::mpsc::{channel, Receiver, Sender};

/// Hands the emulator's events to whoever holds the receiver.
#[derive(Clone)]
pub(crate) struct Listener(Sender<Event>);

#[cfg(test)]
impl Listener {
    /// For an emulator with no shell behind it.
    pub(crate) fn unheard() -> Self {
        Self(channel().0)
    }
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

pub struct Terminal {
    term: Arc<FairMutex<Term<Listener>>>,
    sender: EventLoopSender,
    events: Option<Receiver<Event>>,
    io: Option<JoinHandle<(EventLoop<tty::Pty, Listener>, State)>>,
    /// How a dropped Terminal ends its shell, on Unix (`hangup`).
    #[cfg(unix)]
    hangup: Option<hangup::Hangup>,
    #[cfg(windows)]
    shell: Option<u32>,
    /// Ends the shell with this Terminal, or with the process holding it
    /// however that ends.
    #[cfg(windows)]
    _job: Option<Job>,
    columns: u16,
    lines: u16,
}

#[cfg(unix)]
mod hangup;
mod jobs;

impl Terminal {
    /// Start the platform shell in `directory`, keeping `scrollback`
    /// lines of history, at `columns` by `lines` — the pane's size as the
    /// caller reckons it, so the shell's first prompt is drawn to fit; the
    /// view sets the measured size on its first frame.
    pub fn spawn(directory: &Path, scrollback: usize, (columns, lines): (u16, u16)) -> io::Result<Self> {
        #[cfg(unix)]
        let shell = Some(hangup::login_shell());
        #[cfg(not(unix))]
        let shell = None;
        Self::spawn_with_shell(directory, shell, scrollback, (columns, lines))
    }

    /// Run a program directly on the PTY, preserving its argument boundaries.
    /// `directory` is the local process's working directory, including for SSH.
    pub fn spawn_command(
        directory: &Path,
        program: &str,
        args: Vec<String>,
        scrollback: usize,
        size: (u16, u16),
    ) -> io::Result<Self> {
        Self::spawn_with_shell(directory, Some(tty::Shell::new(program.into(), args)), scrollback, size)
    }

    fn spawn_with_shell(
        directory: &Path,
        shell: Option<tty::Shell>,
        scrollback: usize,
        (columns, lines): (u16, u16),
    ) -> io::Result<Self> {
        // Left to the pty, a missing folder is quietly swapped for the home one.
        if !directory.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} is not a folder", directory.display()),
            ));
        }
        let (events_tx, events) = channel();
        let listener = Listener(events_tx);
        let config = Config {
            scrolling_history: scrollback,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(
            config,
            &TermSize::new(columns as usize, lines as usize),
            listener.clone(),
        )));
        #[cfg(windows)]
        let escape_args = shell.is_some();
        let options = tty::Options {
            shell,
            #[cfg(windows)]
            escape_args,
            working_directory: Some(directory.to_path_buf()),
            env: HashMap::from([
                ("TERM".to_string(), "xterm-256color".to_string()),
                ("COLORTERM".to_string(), "truecolor".to_string()),
            ]),
            ..tty::Options::default()
        };
        let size = WindowSize {
            num_lines: lines,
            num_cols: columns,
            cell_width: 1,
            cell_height: 1,
        };
        let pty = tty::new(&options, size, 0)?;
        #[cfg(unix)]
        let hangup = hangup::Hangup::of(&pty)?;
        #[cfg(windows)]
        let shell = pty.child_watcher().pid().map(std::num::NonZeroU32::get);
        #[cfg(windows)]
        // SAFETY: `pty` holds the handle open for this borrow. A shell that
        // has already exited refuses the job, and needs none.
        let job = Job::assign_alone(&unsafe { BorrowedHandle::borrow_raw(pty.child_watcher().raw_handle()) }).ok();
        let event_loop = EventLoop::new(term.clone(), listener, pty, options.drain_on_exit, false)?;
        let sender = event_loop.channel();
        let io = event_loop.spawn();
        Ok(Self {
            term,
            sender,
            events: Some(events),
            io: Some(io),
            #[cfg(unix)]
            hangup: Some(hangup),
            #[cfg(windows)]
            shell,
            #[cfg(windows)]
            _job: job,
            columns,
            lines,
        })
    }

    /// The programs the shell runs beside itself, by name: what closing the
    /// terminal would end.
    pub(crate) fn jobs(&self) -> Vec<String> {
        #[cfg(unix)]
        return self
            .hangup
            .as_ref()
            .map(hangup::Hangup::jobs)
            .unwrap_or_default();
        #[cfg(windows)]
        return self.shell.map(jobs::of).unwrap_or_default();
    }

    /// The emulator's events, once: the view that draws this shell holds them.
    pub(crate) fn take_events(&mut self) -> Option<Receiver<Event>> {
        self.events.take()
    }

    /// Read or change the emulator under its lock.
    pub(crate) fn with<R>(&self, act: impl FnOnce(&mut Term<Listener>) -> R) -> R {
        act(&mut self.term.lock())
    }

    /// Bytes for the shell's stdin.
    pub(crate) fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let _ = self.sender.send(Msg::Input(bytes.into()));
    }

    /// Text pasted: bracketed where the shell asked for it, and with line
    /// ends as the terminal sends them (`\r`).
    pub(crate) fn paste(&self, text: &str) {
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if self.with(|term| term.mode().contains(TermMode::BRACKETED_PASTE)) {
            self.write(format!("\x1b[200~{text}\x1b[201~").into_bytes());
        } else {
            self.write(text.into_bytes());
        }
    }

    /// The grid's size in cells, and the cell's in pixels, as the pane
    /// measures them.
    pub(crate) fn resize(&mut self, columns: u16, lines: u16, cell_width: u16, cell_height: u16) {
        let (columns, lines) = (columns.max(2), lines.max(1));
        if (columns, lines) == (self.columns, self.lines) {
            return;
        }
        self.columns = columns;
        self.lines = lines;
        self.with(|term| term.resize(TermSize::new(columns as usize, lines as usize)));
        let _ = self.sender.send(Msg::Resize(WindowSize {
            num_lines: lines,
            num_cols: columns,
            cell_width,
            cell_height,
        }));
    }

    pub(crate) fn size(&self) -> (u16, u16) {
        (self.columns, self.lines)
    }

    /// Scroll the view through the scrollback.
    pub(crate) fn scroll(&self, scroll: Scroll) {
        self.with(|term| term.scroll_display(scroll));
    }

    /// Begin a selection of `kind` at the cell under a press.
    pub(crate) fn select_from(&self, kind: SelectionType, at: Point, side: Side) {
        self.with(|term| term.selection = Some(Selection::new(kind, at, side)));
    }

    /// Grow the selection to the cell under the pointer.
    pub(crate) fn select_to(&self, at: Point, side: Side) {
        self.with(|term| {
            if let Some(selection) = term.selection.as_mut() {
                selection.update(at, side);
            }
        });
    }

    pub(crate) fn clear_selection(&self) {
        self.with(|term| term.selection = None);
    }

    /// Select every line, scrollback included.
    pub(crate) fn select_all(&self) {
        self.with(|term| {
            let top = Point::new(term.topmost_line(), Column(0));
            let bottom = Point::new(term.bottommost_line(), term.last_column());
            let mut selection = Selection::new(SelectionType::Simple, top, Side::Left);
            selection.update(bottom, Side::Right);
            term.selection = Some(selection);
        });
    }

    /// The selected text, if any.
    pub(crate) fn selected_text(&self) -> Option<String> {
        self.with(|term| term.selection_to_string()).filter(|text| !text.is_empty())
    }

    /// Clear the screen and the scrollback, and ask the shell to redraw its
    /// prompt (the shell's own `clear`: ^L).
    pub(crate) fn clear(&self) {
        self.with(|term| {
            term.selection = None;
            term.grid_mut().clear_history();
        });
        self.write(&b"\x0c"[..]);
    }

    /// Everything the grid holds, lines trimmed of their trailing blanks:
    /// what the tests read.
    #[cfg(test)]
    pub(crate) fn text(&self) -> String {
        self.with(|term| {
            let (start, end) = (
                Point::new(term.topmost_line(), Column(0)),
                Point::new(term.bottommost_line(), term.last_column()),
            );
            term.bounds_to_string(start, end)
        })
    }

    /// The cell at screen row `line` (from the top), column `column`.
    pub(crate) fn point(line: usize, column: usize, display_offset: usize) -> Point {
        Point::new(Line(line as i32 - display_offset as i32), Column(column))
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.sender.send(Msg::Shutdown);
        let Some(io) = self.io.take() else { return };
        #[cfg(unix)]
        if let Some(hangup) = self.hangup.take() {
            hangup.end(io);
            return;
        }
        #[cfg(windows)]
        {
            // Alacritty owns the ConPTY and its child watcher. Dropping the
            // returned event loop closes the pseudoconsole (and attached
            // clients). ClosePseudoConsole can block on older Windows, so
            // joining and dropping it must also stay off the UI thread.
            std::thread::spawn(move || drop(io.join()));
        }
        #[cfg(not(windows))]
        drop(io);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_for(terminal: &Terminal, needle: &str) -> String {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let text = terminal.text();
            if text.contains(needle) || Instant::now() > until {
                return text;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ferrite-terminal-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn the_shell_starts_in_the_folder_and_runs_what_is_written() {
        let dir = scratch("cwd");
        let terminal = Terminal::spawn(&dir, 1000, (80, 24)).unwrap();
        terminal.write(&b"pwd; echo ferrite-$((6*7))\r"[..]);
        let text = wait_for(&terminal, "ferrite-42");
        assert!(text.contains("ferrite-42"), "{text}");
        assert!(text.contains(dir.to_str().unwrap()), "in its folder: {text}");
    }

    #[test]
    fn a_missing_folder_is_refused() {
        let gone = scratch("gone").join("nowhere");
        let error = Terminal::spawn(&gone, 1000, (80, 24)).err().expect("no shell in a missing folder");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn an_explicit_command_preserves_arguments_local_directory_and_terminal_input() {
        let dir = scratch("command with spaces");
        let argument = "remote folder; $(printf injected) 'quoted'";
        let terminal = Terminal::spawn_command(
            &dir,
            "/bin/sh",
            vec![
                "-c".into(),
                "printf 'argument=<%s>\\ndirectory=<%s>\\n' \"$1\" \"$PWD\"; IFS= read -r line; printf 'input=<%s>\\n' \"$line\"; exec /bin/sh".into(),
                "terminal-test".into(),
                argument.into(),
            ],
            1000,
            (240, 24),
        )
        .unwrap();
        let text = wait_for(&terminal, "directory=<");
        assert!(text.contains(&format!("argument=<{argument}>")), "{text}");
        assert!(text.contains(&format!("directory=<{}>", dir.display())), "{text}");
        terminal.write(&b"hello terminal\r"[..]);
        let text = wait_for(&terminal, "input=<hello terminal>");
        assert!(text.contains("input=<hello terminal>"), "{text}");
    }

    #[test]
    fn a_missing_program_does_not_start_the_default_shell() {
        let dir = scratch("missing-program");
        let program = dir.join("not-a-program");
        assert!(Terminal::spawn_command(&dir, program.to_str().unwrap(), vec![], 1000, (80, 24)).is_err());
    }

    #[test]
    fn a_resize_reaches_the_shell() {
        let terminal_dir = scratch("size");
        let mut terminal = Terminal::spawn(&terminal_dir, 1000, (80, 24)).unwrap();
        terminal.resize(100, 30, 8, 16);
        assert_eq!(terminal.size(), (100, 30));
        terminal.write(&b"stty size\r"[..]);
        let text = wait_for(&terminal, "30 100");
        assert!(text.contains("30 100"), "{text}");
    }

    #[test]
    fn a_selection_copies_its_text_and_paste_types_it() {
        let dir = scratch("select");
        let terminal = Terminal::spawn(&dir, 1000, (80, 24)).unwrap();
        terminal.paste("echo hello-selected\n");
        let text = wait_for(&terminal, "\nhello-selected");
        assert!(text.contains("\nhello-selected"), "the shell ran it: {text}");
        terminal.select_all();
        let selected = terminal.selected_text().expect("a selection");
        assert!(selected.contains("hello-selected"));
        terminal.clear_selection();
        assert_eq!(terminal.selected_text(), None);
    }

    #[test]
    #[cfg(unix)]
    fn dropping_a_terminal_never_waits_on_its_shell() {
        let dir = scratch("quick-drop");
        let began = Instant::now();
        for _ in 0..25 {
            drop(Terminal::spawn(&dir, 1000, (80, 24)).unwrap());
        }
        assert!(began.elapsed() < hangup::GRACE, "a drop waited on its shell");
    }

    #[test]
    #[cfg(unix)]
    fn dropping_it_ends_the_shell() {
        let dir = scratch("kill");
        let terminal = Terminal::spawn(&dir, 1000, (80, 24)).unwrap();
        terminal.write(&b"echo $$ > pid.txt\r"[..]);
        let pid_file = dir.join("pid.txt");
        let until = Instant::now() + Duration::from_secs(10);
        while !pid_file.exists() || std::fs::read_to_string(&pid_file).unwrap_or_default().trim().is_empty() {
            assert!(Instant::now() < until, "the shell never wrote its pid");
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        drop(terminal);
        let alive = || std::process::Command::new("kill").args(["-0", &pid.to_string()]).status().unwrap().success();
        let until = Instant::now() + Duration::from_secs(10);
        while alive() {
            assert!(Instant::now() < until, "the shell outlived its terminal");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(all(test, windows))]
mod owner_tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    const SHELLS: i32 = 8;

    /// The console of a shell that has not attached to it yet does not end
    /// the shell, so the owner dies with its shells just started.
    #[test]
    fn a_shell_never_outlives_the_process_that_owns_its_terminal() {
        const OWNER: &str = "FERRITE_TERMINAL_OWNER";
        if std::env::var_os(OWNER).is_some() {
            own_shells_and_die();
        }
        let mut owner = Command::new(std::env::current_exe().unwrap())
            .arg("session::owner_tests::a_shell_never_outlives_the_process_that_owns_its_terminal")
            .args(["--exact", "--nocapture"])
            .env(OWNER, "1")
            .spawn()
            .unwrap();
        // Ends what the owner leaves behind, however this test ends.
        let _leftovers = Job::assign(&owner).unwrap();
        let started = owner.wait().unwrap().code();
        assert_eq!(started, Some(SHELLS), "the owner started its shells");

        // `owner` holds the process's id, so its children are told by it.
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let left = jobs::of(owner.id());
            if left.is_empty() {
                break;
            }
            assert!(Instant::now() < until, "outlived their owner: {left:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Killed as a task manager kills, with no drop and no exit handler,
    /// once every shell has started: the exit code says how many.
    fn own_shells_and_die() -> ! {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        let shells: Vec<_> = (0..SHELLS)
            .map(|_| std::thread::spawn(|| Terminal::spawn(&std::env::temp_dir(), 1000, (80, 24)).unwrap()))
            .collect();
        let shells: Vec<_> = shells.into_iter().map(|shell| shell.join().unwrap()).collect();
        // SAFETY: this process's pseudo-handle needs no closing.
        unsafe { TerminateProcess(GetCurrentProcess(), shells.len() as u32) };
        unreachable!("the owner is dead")
    }
}

//! A provider's output pipe, read a line at a time, which a freeze can
//! stop at a line boundary without closing the pipe (`Parking`), handing
//! back what was read and not yet parsed.
//!
//! The steady path is a plain blocking read. To stop it, Windows cancels
//! the read pending on the pipe (`CancelIoEx`): std reads a child's pipe
//! with `ReadFileEx`, and a cancelled read ends in `ERROR_OPERATION_ABORTED`
//! with what it had taken kept in the line. Unix cannot cancel a blocked
//! `read`, so each fill of the buffer first polls the pipe beside a wake
//! pipe the parker writes to. Either way the interruption is the parker's,
//! never the end of the stream: only its ask says what it means.

use std::io::{self, BufRead, BufReader, Chain, Cursor, Read};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

#[cfg(windows)]
use std::os::windows::io::{AsHandle, AsRawHandle, OwnedHandle};
#[cfg(unix)]
use std::os::fd::{AsFd, AsRawFd};

#[cfg(windows)]
pub(crate) trait Pipe: Read + AsHandle {}
#[cfg(windows)]
impl<P: Read + AsHandle> Pipe for P {}
#[cfg(unix)]
pub(crate) trait Pipe: Read + AsFd {}
#[cfg(unix)]
impl<P: Read + AsFd> Pipe for P {}

/// One pipe read line by line: first the bytes a hand-off carried, then
/// the pipe.
pub(crate) struct Lines<P> {
    reader: BufReader<Chain<Cursor<Vec<u8>>, Source<P>>>,
    parking: Arc<Parking>,
    /// The caller has the last line: it is cleared before the next read.
    handed: bool,
    /// Its lines hand events on: the window's bell rings before each read.
    rings: bool,
}

pub(crate) enum Next {
    /// A line, in the caller's buffer, with its newline unless it ended
    /// the stream.
    Line,
    /// The stream ended, or could not be read.
    End,
    /// The parker asked it to stop: whatever the buffer holds is a line
    /// not yet whole, and nothing more is read until the reader resumes
    /// or is handed over (`unread`).
    Parked,
}

impl<P: Pipe> Lines<P> {
    /// `unread` is read before the pipe: what a frozen reader had taken.
    pub(crate) fn new(pipe: P, unread: Vec<u8>) -> io::Result<Self> {
        #[cfg(windows)]
        let (source, parking) = {
            let second = pipe.as_handle().try_clone_to_owned()?;
            (pipe, Parking::new(second))
        };
        #[cfg(unix)]
        let (source, parking) = {
            let (wake, waker) = io::pipe()?;
            (Source { pipe, wake }, Parking::new(waker))
        };
        Ok(Self {
            reader: BufReader::new(Cursor::new(unread).chain(source)),
            parking: Arc::new(parking),
            handed: false,
            rings: true,
        })
    }

    /// `new`, for lines that hand nothing on (a CLI's stderr): no bell.
    pub(crate) fn quiet(pipe: P, unread: Vec<u8>) -> io::Result<Self> {
        Ok(Self {
            rings: false,
            ..Self::new(pipe, unread)?
        })
    }

    /// How another thread stops this reader.
    pub(crate) fn parking(&self) -> Arc<Parking> {
        Arc::clone(&self.parking)
    }

    /// Read the next line into `line`, which holds the line handed out
    /// last (cleared now) or, after `Parked`, the part already read.
    pub(crate) fn next(&mut self, line: &mut Vec<u8>) -> Next {
        if std::mem::take(&mut self.handed) {
            line.clear();
            if line.capacity() > super::LINE_KEEP {
                line.shrink_to(super::LINE_START);
            }
        }
        loop {
            if self.parking.stop_here() {
                return Next::Parked;
            }
            // What the last line handed on (an event, or an ack on a
            // channel of the Session's own) is there to read.
            if self.rings {
                ferrite_core::doorbell::ring();
            }
            match self.reader.read_until(b'\n', line) {
                Ok(0) if line.is_empty() => return Next::End,
                Ok(_) => {
                    self.handed = true;
                    return Next::Line;
                }
                // The parker's: `stop_here` decides, and a stale one reads on.
                Err(error) if interrupted(&error) => {}
                Err(_) => return Next::End,
            }
        }
    }

    /// What has been read and not handed out: `line` as `Parked` left it,
    /// what the buffer holds, then what is left of the carried bytes.
    pub(crate) fn unread(&self, line: &[u8]) -> Vec<u8> {
        let mut unread = line.to_vec();
        unread.extend_from_slice(self.reader.buffer());
        let carried = self.reader.get_ref().get_ref().0;
        unread.extend_from_slice(&carried.get_ref()[carried.position() as usize..]);
        unread
    }

    pub(crate) fn into_pipe(self) -> P {
        let (_, source) = self.reader.into_inner().into_inner();
        #[cfg(windows)]
        return source;
        #[cfg(unix)]
        return source.pipe;
    }
}

/// How a reader is stopped, shared between it and its parker. The parker
/// `ask`s, then `nudge`s until the reader stops (`Next::Parked`); one that
/// gives up first `abandon`s, and the reader reads on.
pub(crate) struct Parking {
    state: AtomicU8,
    /// A second handle to the pipe: cancelling through it is safe however
    /// the reader's own closes.
    #[cfg(windows)]
    pipe: OwnedHandle,
    #[cfg(unix)]
    waker: io::PipeWriter,
}

const READING: u8 = 0;
const ASKED: u8 = 1;
const PARKED: u8 = 2;
const ABANDONED: u8 = 3;

impl Parking {
    #[cfg(windows)]
    fn new(pipe: OwnedHandle) -> Self {
        Self {
            state: AtomicU8::new(READING),
            pipe,
        }
    }

    #[cfg(unix)]
    fn new(waker: io::PipeWriter) -> Self {
        Self {
            state: AtomicU8::new(READING),
            waker,
        }
    }

    /// Ask the reader to stop at its next line boundary, or in the read it
    /// is blocked in.
    pub(crate) fn ask(&self) {
        self.state.store(ASKED, Ordering::SeqCst);
        #[cfg(unix)]
        {
            use std::io::Write;
            // A full wake pipe already holds a wake.
            let _ = (&self.waker).write(&[1]);
        }
    }

    /// Interrupt the read the reader is blocked in, if it is: repeated
    /// until it has parked, since a cancel issued before its read began
    /// cancels nothing. Unix's wake waits in the pipe, so needs no repeat.
    pub(crate) fn nudge(&self) {
        #[cfg(windows)]
        // SAFETY: the handle is owned, so valid for the call.
        unsafe {
            windows_sys::Win32::System::IO::CancelIoEx(
                self.pipe.as_raw_handle(),
                std::ptr::null(),
            );
        }
    }

    /// Give up asking. A reader that has parked already waits for its
    /// parker to resume or hand it over.
    pub(crate) fn abandon(&self) {
        let _ = self
            .state
            .compare_exchange(ASKED, ABANDONED, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// A parked reader is about to read again.
    pub(crate) fn resume(&self) {
        self.state.store(READING, Ordering::SeqCst);
    }

    /// The reader's side: whether to stop here.
    fn stop_here(&self) -> bool {
        match self.state.load(Ordering::SeqCst) {
            READING => false,
            ASKED => self
                .state
                .compare_exchange(ASKED, PARKED, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok(),
            ABANDONED => {
                let _ = self.state.compare_exchange(
                    ABANDONED,
                    READING,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                );
                false
            }
            _ => true,
        }
    }
}

/// What the reader reads the pipe through.
#[cfg(windows)]
type Source<P> = P;

/// Unix: the pipe, read only once `poll` says it or the wake pipe is ready.
#[cfg(unix)]
struct Source<P> {
    pipe: P,
    wake: io::PipeReader,
}

#[cfg(unix)]
impl<P: Pipe> Read for Source<P> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut fds = [
            libc::pollfd {
                fd: self.pipe.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.wake.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        loop {
            // SAFETY: `fds` outlives the call, and its length is passed.
            if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) } < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if fds[1].revents != 0 {
                // Taken, so a wake answers one interruption.
                let _ = self.wake.read(&mut [0; 64]);
                return Err(io::Error::other(Woken));
            }
            if fds[0].revents != 0 {
                return self.pipe.read(buffer);
            }
        }
    }
}

/// The error a Unix reader's wake reads as.
#[cfg(unix)]
#[derive(Debug)]
struct Woken;

#[cfg(unix)]
impl std::fmt::Display for Woken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("woken by its parker")
    }
}

#[cfg(unix)]
impl std::error::Error for Woken {}

/// Whether a read ended because the parker interrupted it.
fn interrupted(error: &io::Error) -> bool {
    #[cfg(windows)]
    return error.raw_os_error()
        == Some(windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED as i32);
    #[cfg(unix)]
    return error.get_ref().is_some_and(|inner| inner.is::<Woken>());
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    /// One huge line (a large tool result) must not keep its buffer for
    /// the rest of the Session's life.
    #[test]
    fn a_huge_line_does_not_keep_its_buffer_for_the_lines_after_it() {
        let huge = 5 * 1024 * 1024;
        let (pipe, mut writer) = io::pipe().unwrap();
        let writing = std::thread::spawn(move || {
            writer.write_all(format!("{}\nsmall\n", "x".repeat(huge)).as_bytes())
        });
        let mut lines = Lines::new(pipe, Vec::new()).unwrap();
        let mut line = Vec::new();
        assert!(matches!(lines.next(&mut line), Next::Line));
        assert_eq!(line.len(), huge + 1);
        assert!(matches!(lines.next(&mut line), Next::Line));
        assert_eq!(line, b"small\n");
        assert!(
            line.capacity() <= super::super::LINE_KEEP,
            "a {} byte buffer kept after the huge line",
            line.capacity()
        );
        assert!(matches!(lines.next(&mut line), Next::End));
        writing.join().unwrap().unwrap();
    }

    /// Lines that hand nothing on, a CLI's stderr, never wake the window;
    /// a Session's events do. The bell is the process's: nextest gives
    /// this test a process of its own.
    #[test]
    fn quiet_lines_read_without_waking_the_window() {
        let read = |lines: io::Result<Lines<io::PipeReader>>| {
            let mut lines = lines.unwrap();
            let mut line = Vec::new();
            let before = ferrite_core::doorbell::rung();
            while matches!(lines.next(&mut line), Next::Line) {}
            ferrite_core::doorbell::rung() - before
        };
        let pipe = || {
            let (pipe, mut writer) = io::pipe().unwrap();
            writer.write_all(b"warning: one\nwarning: two\n").unwrap();
            pipe
        };
        assert_eq!(read(Lines::quiet(pipe(), Vec::new())), 0);
        assert!(read(Lines::new(pipe(), Vec::new())) > 0);
    }
}

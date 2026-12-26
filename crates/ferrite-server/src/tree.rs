//! One connection's tree ops (ADR 0048), run on a thread of their own in
//! the order they were asked: a sender asks ahead of the replies, and a
//! write's chunks must land in order. The setup home a sync holds is held
//! by its connection's Session (ADR 0050): let go as the connection goes,
//! and once it asks nothing for `HOLD_QUIET`.

use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ferrite_core::chunked::Cancellation;
use ferrite_engine::connection::{ClientId, Heard};
use ferrite_core::protocol::{Done, ErrorCode, WireError};
use ferrite_core::settings::Settings;
use ferrite_core::tree::{Request, Session};

use super::failed;

/// At most this many connections send trees at once.
pub(super) const MOST: usize = 16;

/// What a connection asks, under the number its answer goes by.
pub(super) type Ask = (u64, Request);

/// Dropped as its connection goes: what it was asked and has not begun is
/// never run, the files it was writing are dropped with their temporary
/// files, and the setup home it held is let go.
pub(super) struct Lane {
    asked: Sender<Ask>,
    gone: Cancellation,
    /// This machine's settings, read again after an op wrote them.
    settings: Arc<Mutex<Option<Settings>>>,
}

impl Lane {
    /// Each answer goes to the pump on `heard`.
    pub(super) fn open(client: ClientId, heard: Sender<Heard>, settings_dir: PathBuf) -> Self {
        let session = || Session::installing(ferrite_engine::providers::plugin_installs());
        Self::serving(client, heard, settings_dir, Receiver::recv_timeout, session)
    }

    /// `open`, its ops run by the Session `session` makes on the Lane's
    /// own thread. `next` waits for an ask for as long as it is told, after
    /// which the connection has gone quiet.
    pub(super) fn serving(
        client: ClientId,
        heard: Sender<Heard>,
        settings_dir: PathBuf,
        mut next: impl FnMut(&Receiver<Ask>, Duration) -> Result<Ask, RecvTimeoutError> + Send + 'static,
        session: impl FnOnce() -> Session + Send + 'static,
    ) -> Self {
        let (asked, asks) = mpsc::channel::<Ask>();
        let gone = Cancellation::default();
        let going = gone.clone();
        let settings = Arc::new(Mutex::new(None));
        let changed = Arc::clone(&settings);
        std::thread::spawn(move || {
            ferrite_core::spawn::serve_the_operator();
            let mut session = session();
            loop {
                match next(&asks, session.quiet()) {
                    Ok((request, operation)) => {
                        if going.check().is_err() {
                            return;
                        }
                        let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            session.execute(operation)
                        }))
                        .unwrap_or_else(|_| Err(io::Error::other("the tree op ended")))
                        .map(|reply| Some(Done::Tree { reply }))
                        .map_err(refused);
                        if session.take_settings_changed() {
                            match Settings::load(&settings_dir) {
                                Ok(settings) => {
                                    *changed.lock().unwrap_or_else(PoisonError::into_inner) = Some(settings);
                                }
                                Err(error) => {
                                    ferrite_core::log!("server: settings.json could not be read: {error}");
                                }
                            }
                        }
                        if heard.send(Heard::Answered(client, request, answer)).is_err() {
                            return;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => session.expire(),
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        Self { asked, gone, settings }
    }

    pub(super) fn ask(&self, request: u64, operation: Request) {
        let _ = self.asked.send((request, operation));
    }

    /// This machine's settings, if an op wrote them since this was asked.
    pub(super) fn take_settings(&self) -> Option<Settings> {
        self.settings.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.gone.cancel();
    }
}

/// `failed`, but what this Server does not do says so: `unsupported`.
fn refused(error: io::Error) -> WireError {
    match error.kind() {
        io::ErrorKind::Unsupported => WireError {
            code: ErrorCode::Unsupported,
            message: error.to_string(),
        },
        _ => failed(error),
    }
}

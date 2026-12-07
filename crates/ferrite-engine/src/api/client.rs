//! The caller's end of this computer's API socket, which the `ferrite`
//! CLI and `ferrite mcp` ask through, a restart's gap included. A Server
//! that restarts hands every Thread to its successor, but for a moment
//! nothing listens: on Windows until the successor claims the pipe's name
//! once the Server before it has exited, on Unix across its `exec`. While a
//! restart is under way, its mark standing ([`super::restart_mark`]), a
//! call that meets the gap is asked again, for up to [`WINDOW`] from its
//! first failure:
//!
//! - one whose connection was refused: nothing was sent;
//! - one whose connection ended before its answer began, only when it
//!   reads or waits (`resendable`), since asking again changes nothing.
//!   Anything else may have been carried out, and fails as it always has.
//!
//! With no restart under way, a call fails at once, as it always has.
//!
//! A subscription that has had its answer is never asked again: its events
//! carry nothing to resume from, so a second one would repeat what the
//! first told and miss what changed between them.

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use ferrite_core::link::{self, Lines, Stream};

use super::{Method, Request};

/// How long a call keeps asking a Server that does not answer, from its
/// first failure, and how long a restart's mark stands for one under way:
/// a restart's gap is a few seconds, so an older mark is a restart that
/// never finished.
pub(super) const WINDOW: Duration = Duration::from_secs(15);
/// The pause before asking again, doubling each time up to `LONGEST_PAUSE`.
const FIRST_PAUSE: Duration = Duration::from_millis(50);
const LONGEST_PAUSE: Duration = Duration::from_millis(500);

/// Why a call has no answer.
#[derive(Debug)]
pub(super) enum Unanswered {
    /// No Server took the connection.
    Unreached(io::Error),
    /// The connection ended or broke before an answer: the request may
    /// have been carried out all the same.
    Lost(io::Error),
}

/// A request's answer, the first line back, and the connection it came on,
/// which a subscription's events follow.
pub(super) struct Answer {
    pub(super) line: Vec<u8>,
    pub(super) rest: Lines<Stream>,
}

/// Ask the Server at `socket`, through a restart's gap.
pub(super) fn ask(socket: &Path, request: &Request) -> Result<Answer, Unanswered> {
    ask_within(socket, request, WINDOW)
}

/// [`ask`], asking again for up to `window` from the first failure.
pub(super) fn ask_within(
    socket: &Path,
    request: &Request,
    window: Duration,
) -> Result<Answer, Unanswered> {
    let asked = Instant::now();
    let mut retry: Option<Retry> = None;
    let mut attempt = request.clone();
    loop {
        let failure = match ask_once(socket, &attempt) {
            Ok(answer) => return Ok(answer),
            Err(failure) => failure,
        };
        if !restarting(socket) {
            // A restart that ended between a refusal and this look took its
            // mark away only once its successor listened: one more asking,
            // at once, tells that from no Server at all.
            return match failure {
                Unanswered::Unreached(_) => ask_once(socket, &attempt),
                lost => Err(lost),
            };
        }
        let again = match &failure {
            Unanswered::Unreached(_) => true,
            // Data that is no answer is not a dropped connection: asking
            // again would read the same.
            Unanswered::Lost(error) => {
                error.kind() != io::ErrorKind::InvalidData && resendable(&request.method)
            }
        };
        let retry = retry.get_or_insert_with(|| Retry::new(window));
        if !again || !retry.pause() {
            return Err(failure);
        }
        attempt = request.clone();
        spend(&mut attempt.method, asked.elapsed());
    }
}

fn ask_once(socket: &Path, request: &Request) -> Result<Answer, Unanswered> {
    let mut stream = link::connect(socket).map_err(Unanswered::Unreached)?;
    link::send(&mut stream, request).map_err(Unanswered::Lost)?;
    let mut rest = Lines::new(stream);
    match rest.next_line() {
        Ok(Some(line)) => Ok(Answer { line, rest }),
        Ok(None) => Err(Unanswered::Lost(io::ErrorKind::UnexpectedEof.into())),
        Err(error) => Err(Unanswered::Lost(error)),
    }
}

/// Whether a restart is under way at `socket`: its mark stands, set less
/// than [`WINDOW`] ago. A mark dated in the future is no restart either,
/// so a clock set back cannot hold callers.
fn restarting(socket: &Path) -> bool {
    std::fs::metadata(super::restart_mark(socket))
        .and_then(|mark| mark.modified())
        .is_ok_and(|set| set.elapsed().is_ok_and(|age| age < WINDOW))
}

/// Whether asking again changes nothing: it reads, or waits on what a read
/// would show (`agent.wait` on a Thread's Attention or turn, `host_poll`
/// after a `seq`), so a second asking answers as the first would have.
/// Every other operation may have been carried out before its connection
/// dropped: a prompt, a start, an answer, a tool call, a Workflow's draft.
fn resendable(method: &Method) -> bool {
    matches!(
        method,
        Method::ThreadList(_)
            | Method::ThreadGet(_)
            | Method::AgentWait(_)
            | Method::AgentRead(_)
            | Method::AgentResult(_)
            | Method::DecisionList(_)
            | Method::ProjectList(_)
            | Method::ProjectGet(_)
            | Method::MachineList(_)
            | Method::EventsSubscribe(_)
            | Method::TaskList(_)
            | Method::TaskGet(_)
            | Method::WorkflowList(_)
            | Method::WorkflowGet(_)
            | Method::ProposalList(_)
            | Method::IdentityGet(_)
            | Method::ProviderList(_)
            | Method::DelegateGet(_)
            | Method::DelegateList(_)
            | Method::DelegateDefaults(_)
            | Method::SubagentGet(_)
            | Method::SubagentList(_)
            | Method::SubagentHostPoll(_)
            | Method::ToolsList(_)
            | Method::WindowFind(_)
            | Method::WindowText(_)
            | Method::WindowFocus(_)
    )
}

/// A wait asked again has what is left of its timeout, which counts from
/// the first asking.
fn spend(method: &mut Method, spent: Duration) {
    let timeout_ms = match method {
        Method::AgentWait(params) => &mut params.timeout_ms,
        Method::SubagentHostPoll(params) => &mut params.timeout_ms,
        _ => return,
    };
    if let Some(ms) = timeout_ms {
        let spent = u64::try_from(spent.as_millis()).unwrap_or(u64::MAX);
        *ms = ms.saturating_sub(spent);
    }
}

/// When to ask again, and until when.
struct Retry {
    until: Instant,
    pause: Duration,
}

impl Retry {
    fn new(window: Duration) -> Self {
        Self {
            until: Instant::now() + window,
            pause: FIRST_PAUSE,
        }
    }

    /// Wait before asking again: `false` once the window has passed.
    fn pause(&mut self) -> bool {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        std::thread::sleep(self.pause.min(left));
        self.pause = (self.pause * 2).min(LONGEST_PAUSE);
        true
    }
}

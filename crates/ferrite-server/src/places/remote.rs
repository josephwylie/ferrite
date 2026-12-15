//! Places across computers (ADR 0057): a Session on another computer than
//! its server's home holds its place there over Peers. Its Server names a
//! holder and asks `endpoint.hold` for it, each answer given once where it
//! stands moves or the wait ends, as `subagent.host_poll` is; it asks
//! again for as long as the Session lives, and `endpoint.release` gives
//! the place back, saying why. The home answers both from its places.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use ferrite_core::endpoint::{EndpointName, GivenBack};
use ferrite_core::machine::Machine;
use ferrite_core::server::ServerId;
use ferrite_engine::api::schema::{EndpointHoldParams, EndpointParams, EndpointReleaseParams, HoldSpot};
use ferrite_engine::api::{ApiError, CallerId, Code, Method};

use super::{spawn, Spot, ASK, SILENT};
use crate::peers::{PeerFailure, Peers};
use crate::Server;

/// How long a holder that could not reach its home waits to ask again.
const AGAIN: Duration = Duration::from_secs(2);
/// How long an ask waits for its answer: the home's wait, and the way.
pub(super) const ANSWER: Duration = Duration::from_secs(ASK.as_secs() + 10);

impl Server {
    /// Where a holder on another computer stands for a place on a server
    /// this Server is home to, answered off the pump once it moves.
    pub(crate) fn api_endpoint_hold(&mut self, caller: CallerId, request: &str, params: EndpointHoldParams) -> Option<Result<Value, ApiError>> {
        let name = match EndpointName::parse(&params.endpoint) {
            Ok(name) => name,
            Err(why) => return Some(Err(ApiError::new(Code::InvalidRequest, why))),
        };
        let places = self.places.clone();
        let wait = params.timeout_ms.map_or(ASK, Duration::from_millis).min(ASK);
        self.answer_off_pump(caller, request.to_owned(), move || {
            let seen = params.seen.map(spot);
            match places.hold(&name, params.holder, params.holding, seen.as_ref(), wait) {
                Spot::Refused(why) => Err(ApiError::new(Code::Failed, why)),
                held => Ok(json!({ "spot": wire(&held) })),
            }
        });
        None
    }

    /// Give back a holder's place, or spot, on a server this Server is
    /// home to.
    pub(crate) fn api_endpoint_release(&mut self, params: EndpointReleaseParams) -> Result<Value, ApiError> {
        let name = EndpointName::parse(&params.endpoint).map_err(|why| ApiError::new(Code::InvalidRequest, why))?;
        self.places.release(&name, params.holder, params.why);
        Ok(json!({ "ok": true }))
    }

    /// Where a server this Server is home to listens on this computer's
    /// loopback, for `ferrited endpoint-bridge` and the gateway's route to
    /// carry a connection to it.
    pub(crate) fn api_endpoint_address(&self, params: &EndpointParams) -> Result<Value, ApiError> {
        let name = EndpointName::parse(&params.endpoint).map_err(|why| ApiError::new(Code::InvalidRequest, why))?;
        let address = self.held.carried(&name).map_err(|why| ApiError::new(Code::Failed, why))?;
        Ok(json!({ "address": address.as_str() }))
    }
}

pub(super) fn spot(wire: HoldSpot) -> Spot {
    match wire {
        HoldSpot::Waiting { ahead } => Spot::Waiting { ahead },
        HoldSpot::Waking => Spot::Waking,
        HoldSpot::Held { wanted } => Spot::Held { wanted },
        HoldSpot::Lost => Spot::Lost,
    }
}

pub(super) fn wire(spot: &Spot) -> Option<HoldSpot> {
    Some(match spot {
        Spot::Waiting { ahead } => HoldSpot::Waiting { ahead: *ahead },
        Spot::Waking => HoldSpot::Waking,
        Spot::Held { wanted } => HoldSpot::Held { wanted: *wanted },
        Spot::Lost => HoldSpot::Lost,
        Spot::Refused(_) => return None,
    })
}

/// The holders this Server names for its Sessions on servers another
/// computer is home to.
pub(crate) struct Holders {
    peers: Arc<Peers>,
    /// Unique to this Server and this run of it, and unguessable: a holder
    /// is the only name a home knows it by.
    prefix: String,
    made: AtomicU64,
}

impl Holders {
    pub(crate) fn new(peers: Arc<Peers>, server: &ServerId) -> Self {
        Self {
            peers,
            prefix: format!("{}-{}", server.as_str(), ferrite_core::machine::remote::random_secret(16)),
            made: AtomicU64::new(0),
        }
    }

    /// Take a place on `name`, whose home is the Server `home`, for a
    /// Session here, telling `told` each move of its wait; the wait ends,
    /// its spot given back, once `cancelled` is set.
    pub(crate) fn take(
        &self,
        home: &ServerId,
        name: &EndpointName,
        told: &mut dyn FnMut(&Spot),
        cancelled: &AtomicBool,
    ) -> Result<RemotePlace, String> {
        let machine = match self.peers.machine(home) {
            Ok(machine) => machine,
            Err(PeerFailure::Final(_)) => {
                return Err(format!("{name} lives on another computer, which this one is not linked to. Nothing ran."))
            }
            Err(failure) => return Err(unanswered(name, "another computer", &failure)),
        };
        let holder = format!("{}-{}", self.prefix, self.made.fetch_add(1, Ordering::Relaxed));
        let ask = Ask {
            peers: Arc::clone(&self.peers),
            home: home.clone(),
            name: name.clone(),
            holder,
        };
        let mut seen = None;
        loop {
            let answer = match heard(&ask.off(false, seen.clone()), || cancelled.load(Ordering::Relaxed), &self.peers) {
                Heard::Answer(answer) => answer,
                Heard::GivenUp => {
                    ask.release(GivenBack::Ended);
                    return Err(format!("The wait for {name} was cancelled. Nothing ran."));
                }
                Heard::Late => Err(late()),
            };
            match answer {
                Ok(HoldSpot::Held { wanted }) => return Ok(RemotePlace::keep(ask, machine, wanted)),
                Ok(HoldSpot::Lost) => return Err(format!("The place on {name} was given back. Nothing ran.")),
                Ok(waiting) => {
                    if seen.as_ref() != Some(&waiting) {
                        told(&spot(waiting.clone()));
                    }
                    seen = Some(waiting);
                }
                Err(failure) => {
                    ask.release(GivenBack::Ended);
                    return Err(refused(name, &machine.name, &failure));
                }
            }
        }
    }
}

/// How the Session's Server asks the home after the holder `holder`.
#[derive(Clone)]
struct Ask {
    peers: Arc<Peers>,
    home: ServerId,
    name: EndpointName,
    holder: String,
}

impl Ask {
    fn hold(&self, holding: bool, seen: Option<HoldSpot>) -> Result<HoldSpot, PeerFailure> {
        let method = Method::EndpointHold(EndpointHoldParams {
            endpoint: self.name.as_str().to_owned(),
            holder: self.holder.clone(),
            holding,
            seen,
            timeout_ms: Some(ASK.as_millis() as u64),
        });
        let answer = self.peers.call(&self.home, method)?;
        serde_json::from_value(answer["spot"].clone())
            .map_err(|_| PeerFailure::Unsupported(format!("`endpoint.hold` answered without a spot: {answer}")))
    }

    /// `hold` on a thread of its own, whose answer comes on the channel.
    fn off(&self, holding: bool, seen: Option<HoldSpot>) -> mpsc::Receiver<Result<HoldSpot, PeerFailure>> {
        let (answer, answered) = mpsc::channel();
        let ask = self.clone();
        spawn("ferrite-endpoint-hold", move || drop(answer.send(ask.hold(holding, seen))));
        answered
    }

    /// Give the place back as `why` says, off this thread: the home lets
    /// go of a holder that stops asking anyway.
    fn release(&self, why: GivenBack) {
        let ask = self.clone();
        spawn("ferrite-endpoint-release", move || {
            let method = Method::EndpointRelease(EndpointReleaseParams {
                endpoint: ask.name.as_str().to_owned(),
                holder: ask.holder.clone(),
                why,
            });
            if let Err(failure) = ask.peers.call(&ask.home, method) {
                ferrite_core::log!("server: a place on {} was not given back: {:?}", ask.name, failure.failure);
            }
        });
    }
}

/// A place a Session here holds on a server another computer is home to:
/// asked after for as long as it is kept, and given back when dropped.
pub(crate) struct RemotePlace {
    kept: Arc<Kept>,
    ask: Ask,
    /// How this computer reaches the home.
    machine: Machine,
    /// Why it is given back once dropped.
    why: GivenBack,
}

#[derive(Default)]
struct Kept {
    wanted: AtomicBool,
    /// The home no longer holds it.
    lost: AtomicBool,
    dropped: AtomicBool,
}

impl RemotePlace {
    /// Keep the place `ask` holds, last heard `wanted`: ask again for as
    /// long as it is kept, each ask answered once its spot moves from what
    /// was last heard. Lost once the home says so, or refuses in a way no
    /// ask again changes, or once it has not answered for as long as it
    /// keeps a holder it does not hear from: it has let the place go.
    fn keep(ask: Ask, machine: Machine, wanted: bool) -> Self {
        let kept = Arc::new(Kept {
            wanted: AtomicBool::new(wanted),
            ..Kept::default()
        });
        let keeper = Arc::clone(&kept);
        let asking = ask.clone();
        spawn("ferrite-endpoint-keep", move || {
            let mut seen = HoldSpot::Held { wanted };
            let mut answered = asking.peers.now();
            loop {
                let failure = match heard(&asking.off(true, Some(seen.clone())), || keeper.dropped.load(Ordering::Relaxed), &asking.peers) {
                    Heard::GivenUp => return,
                    Heard::Answer(Ok(HoldSpot::Lost)) => {
                        keeper.lost.store(true, Ordering::Relaxed);
                        return;
                    }
                    Heard::Answer(Ok(spot)) => {
                        if let HoldSpot::Held { wanted } = spot {
                            keeper.wanted.store(wanted, Ordering::Relaxed);
                        }
                        seen = spot;
                        answered = asking.peers.now();
                        continue;
                    }
                    Heard::Answer(Err(failure)) => Some(failure),
                    // Waited out already: asked again at once.
                    Heard::Late => None,
                };
                let unheard = asking.peers.now().saturating_duration_since(answered);
                if failure.as_ref().is_some_and(|failure| !passes(failure)) || unheard >= SILENT {
                    keeper.lost.store(true, Ordering::Relaxed);
                    return;
                }
                if failure.is_some() {
                    std::thread::sleep(AGAIN);
                }
            }
        });
        Self {
            kept,
            ask,
            machine,
            why: GivenBack::Ended,
        }
    }

    pub(crate) fn machine(&self) -> &Machine {
        &self.machine
    }

    /// Whether its Session, at rest, should give the place back: another
    /// waits for it, or the home no longer holds it.
    pub(crate) fn wanted(&self) -> bool {
        self.kept.wanted.load(Ordering::Relaxed) || self.kept.lost.load(Ordering::Relaxed)
    }

    /// Give it back now, as `why` says.
    pub(crate) fn give_back(mut self, why: GivenBack) {
        self.why = why;
    }
}

impl Drop for RemotePlace {
    fn drop(&mut self) {
        self.kept.dropped.store(true, Ordering::Relaxed);
        self.ask.release(self.why);
    }
}

/// What came of waiting on an ask.
enum Heard {
    Answer(Result<HoldSpot, PeerFailure>),
    /// No answer by its deadline.
    Late,
    /// The wait was given up.
    GivenUp,
}

/// Whether asking again may yet be answered: a home not reached now may be
/// soon. A refusal, an expired pairing, a Server too old, another Server
/// answering, or a machine turned off or no longer saved answers the same
/// however often it is asked.
fn passes(failure: &PeerFailure) -> bool {
    match failure {
        PeerFailure::Unreachable(_) | PeerFailure::Silent(_) | PeerFailure::SignIn | PeerFailure::NoFerrited => true,
        PeerFailure::Refused(_) | PeerFailure::Expired | PeerFailure::Final(_) | PeerFailure::Unsupported(_) | PeerFailure::OtherServer { .. } => false,
    }
}

/// Wait on `asked` until it is answered, its deadline on `peers`' clock
/// passes, or `given_up` says so: a link that died without a word answers
/// nothing.
fn heard(asked: &mpsc::Receiver<Result<HoldSpot, PeerFailure>>, given_up: impl Fn() -> bool, peers: &Peers) -> Heard {
    let deadline = peers.now() + ANSWER;
    loop {
        match asked.recv_timeout(Duration::from_millis(100)) {
            Ok(answer) => return Heard::Answer(answer),
            Err(mpsc::RecvTimeoutError::Timeout) if given_up() => return Heard::GivenUp,
            Err(mpsc::RecvTimeoutError::Timeout) if peers.now() >= deadline => return Heard::Late,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Heard::Answer(Err(PeerFailure::Unreachable("the ask ended".into())))
            }
        }
    }
}

/// Why an ask went unanswered past its deadline.
fn late() -> PeerFailure {
    PeerFailure::Unreachable(format!("it did not answer within {} s", ANSWER.as_secs()))
}

/// Why a place on `name` was refused by, or never reached, `machine`.
fn refused(name: &EndpointName, machine: &str, failure: &PeerFailure) -> String {
    match failure {
        // What `peers` makes of an unknown method, or of an answer this
        // Server cannot read: a home from before places.
        PeerFailure::Unsupported(_) => format!("Update Ferrite on {machine} to run {name} from here. Nothing ran."),
        PeerFailure::Refused(refusal) => refusal.message.clone(),
        failure => unanswered(name, machine, failure),
    }
}

fn unanswered(name: &EndpointName, machine: &str, failure: &PeerFailure) -> String {
    let why = match failure {
        PeerFailure::Unreachable(detail) | PeerFailure::Unsupported(detail) | PeerFailure::Final(detail) => detail.clone(),
        PeerFailure::SignIn => "it needs signing in to, from a Ferrite window".into(),
        PeerFailure::Silent(target) => format!("nothing answered at {target}"),
        PeerFailure::Expired => "its paired link expired".into(),
        PeerFailure::NoFerrited => "it has no `ferrited`".into(),
        PeerFailure::OtherServer { .. } => "it answered as another Ferrite server".into(),
        PeerFailure::Refused(refusal) => refusal.message.clone(),
    };
    let why = why.trim_end_matches('.');
    format!("{name} lives on {machine}, which did not answer: {why}. Nothing ran.")
}

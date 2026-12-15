//! The places Sessions here take before their CLI starts (ADR 0057): on a
//! server this machine is home to, from its own line; on one another
//! computer is home to, held over Peers, each connection carried here when
//! the server listens on its home's loopback.

use std::path::PathBuf;
use std::sync::Arc;

use ferrite_core::endpoint::{Address, EndpointName, GivenBack};
use ferrite_core::machine::{self, Dial, Machine};
use ferrite_core::protocol::WireWait;
use ferrite_core::server::ServerId;
use ferrite_engine::session::Starting;
use ferrite_engine::spawner;

use super::{Carried, Holders, Place, Places, RemotePlace, Spot};
use crate::accounts::Accounts;

/// What opens a Tunnel to the server `name` through its home's machine.
pub(crate) type DialEndpoint = Box<dyn Fn(&Machine, &EndpointName) -> Dial + Send + Sync>;

/// The places a Session on this Server takes.
pub(crate) struct Taken {
    places: Places,
    holders: Holders,
    held: Arc<Accounts>,
    here: ServerId,
    dial: DialEndpoint,
}

impl Taken {
    /// Places taken on `places` here and through `holders` elsewhere,
    /// carried connections dialed as the home's machine is reached from
    /// `settings`.
    pub(crate) fn new(places: Places, holders: Holders, held: Arc<Accounts>, here: ServerId, settings: PathBuf) -> Self {
        let dial: DialEndpoint = Box::new(move |machine, name| machine::endpoint_dial(machine, &settings, name));
        Self::dialing(places, holders, held, here, dial)
    }

    pub(crate) fn dialing(places: Places, holders: Holders, held: Arc<Accounts>, here: ServerId, dial: DialEndpoint) -> Self {
        Self {
            places,
            holders,
            held,
            here,
            dial,
        }
    }
}

impl spawner::Places for Taken {
    fn take(&self, name: &EndpointName, address: &Address, starting: &Starting) -> Result<Box<dyn spawner::Place>, String> {
        let mut told = |spot: &Spot| starting.wait(waiting(spot));
        let home = self
            .held
            .home_of(name)
            .ok_or_else(|| format!("{name} is no longer held here. Nothing ran."))?;
        if home == self.here {
            let place = self.places.take(name, &mut told, starting.cancelled())?;
            return Ok(Box::new(Here {
                place,
                address: address.clone(),
            }));
        }
        let held = self.holders.take(&home, name, &mut told, starting.cancelled())?;
        if !address.is_loopback() {
            return Ok(Box::new(Away {
                held,
                carried: None,
                address: address.clone(),
            }));
        }
        let carried = Carried::open((self.dial)(held.machine(), name)).map_err(|error| {
            format!("{name}'s connections could not be carried to {}: {error}. Nothing ran.", held.machine().name)
        })?;
        let address = address.carried_at(carried.port());
        Ok(Box::new(Away {
            held,
            carried: Some(carried),
            address,
        }))
    }
}

/// What a wait at `spot` shows on its Thread.
fn waiting(spot: &Spot) -> Option<WireWait> {
    match spot {
        Spot::Waiting { ahead } => Some(WireWait::Place { ahead: *ahead }),
        Spot::Waking => Some(WireWait::Waking),
        Spot::Held { .. } | Spot::Lost | Spot::Refused(_) => None,
    }
}

/// A place on a server this machine is home to.
struct Here {
    place: Place,
    address: Address,
}

impl spawner::Place for Here {
    fn address(&self) -> &Address {
        &self.address
    }
    fn wanted(&self) -> bool {
        self.place.wanted()
    }
    fn give_back(self: Box<Self>, why: GivenBack) {
        self.place.give_back(why);
    }
}

/// A place on a server another computer is home to; its listener, when
/// its connections are carried, closes before the place is given back.
struct Away {
    carried: Option<Carried>,
    held: RemotePlace,
    address: Address,
}

impl spawner::Place for Away {
    fn address(&self) -> &Address {
        &self.address
    }
    fn wanted(&self) -> bool {
        self.held.wanted()
    }
    fn through(&self) -> Option<&str> {
        self.carried.as_ref().map(|_| self.held.machine().name.as_str())
    }
    fn give_back(self: Box<Self>, why: GivenBack) {
        let Away { carried, held, .. } = *self;
        drop(carried);
        held.give_back(why);
    }
}

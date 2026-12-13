//! The computer's location for the user's Android: GeoClue2's client
//! ([`GeoClue`], in the shared device layer), run while Android wants a location.
//!
//! DSA names itself to GeoClue by its desktop file, `dsa`, which the package installs.

use dsa_host_core::follower::ServiceStarts;
use dsa_host_core::location;
use dsa_transport::Connector;

pub use dsx_hal::location::host::*;

use super::Log;

/// The build the follower names itself by.
const BUILD: &str = "dsa-devices location";

/// Gives the user's Android the computer's location until `stop` is set.
pub fn follow(
    mut connector: Box<dyn Connector>,
    mut starts: Box<dyn ServiceStarts>,
    stop: dsa_transport::Stop,
    log: Log,
) {
    let mut provider = GeoClue::new(dsa_host_core::IDENTITY);
    let log = move |line: &str| log(line);
    location::follow(
        &mut *connector,
        &mut *starts,
        BUILD,
        &mut provider,
        &stop,
        &log,
    );
}

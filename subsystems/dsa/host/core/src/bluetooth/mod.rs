//! The host's Bluetooth, lent to the apps in the guest: [`server`], the client in the user's
//! session that does the guest's requests with the host's Bluetooth, over the local API.
//!
//! The rules every host shares, the relay and the GATT numbering are in the shared device layer,
//! re-exported here with the rest of it.

pub use dsx_hal::bluetooth::*;

pub mod server;

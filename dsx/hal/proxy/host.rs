//! No guest process runs on these hosts yet, so nobody asks.

use super::Way;
use std::net::IpAddr;

pub fn ways(_url: &str) -> Vec<Way> {
    vec![Way::Direct]
}

/// Whether a user's settings send connections through a proxy.
pub struct Proxied;

impl Proxied {
    /// Follows the settings of `user`, and calls `changed` when they change.
    pub fn new(_user: &str, _changed: impl Fn() + Send + 'static) -> Self {
        Self
    }

    /// Whether connections go through a proxy on the network the host has `addresses` on.
    pub fn now(&self, _addresses: &[IpAddr]) -> bool {
        false
    }
}

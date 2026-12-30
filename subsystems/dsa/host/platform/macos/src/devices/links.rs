//! Opening the web links apps in the user's Android open, in the user's default browser.
//!
//! The follower watches the links over the local API and hands each to `/usr/bin/open`,
//! which starts the browser the user chose in System Settings. Only http and https links it
//! has checked itself are handed on: given a file path or another scheme, `open` would start
//! whatever app handles it, and an app in Android must never be able to do that. The link is
//! one argument, never shell text, and it starts with `http`, so `open` cannot take it for
//! one of its options.

use dsa_transport::Connector;

use super::Log;

/// The build the follower names itself by.
const BUILD: &str = "dsa-devices links";

pub use dsa_host_core::links::{HostBrowser, LinkOpener};

/// Watches the links of the user's Android through `connector` and opens each with `opener`,
/// until `stop` is set, waiting for the service while it is away as `starts` says.
pub fn follow(
    mut connector: Box<dyn Connector>,
    mut starts: Box<dyn dsa_host_core::follower::ServiceStarts>,
    opener: &mut dyn LinkOpener,
    stop: dsa_transport::Stop,
    log: Log,
) {
    dsa_host_core::links::follow(&mut *connector, &mut *starts, BUILD, opener, &stop, &*log);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr9_links_that_are_not_web_links_never_reach_open() {
        for url in [
            "file:///etc/passwd",
            "/Applications/Utilities/Terminal.app",
            "javascript:alert(1)",
            "-a Terminal",
            "--help",
            "smb://server/share",
            "x-apple.systempreferences:com.apple.preference.security",
        ] {
            assert!(HostBrowser.open(url).is_err(), "{url} was let through");
        }
    }
}

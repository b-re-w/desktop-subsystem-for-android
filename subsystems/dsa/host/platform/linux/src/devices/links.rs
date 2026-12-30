//! Opening the web links apps in the user's Android open, in the user's default browser.
//!
//! The follower watches the links over the local API and hands each to `xdg-open`, which
//! starts the browser the user chose on their desktop. Only http and https links it has
//! checked itself are handed on: given a file path or another scheme, `xdg-open` would start
//! whatever program handles it, and an app in Android must never be able to do that. The
//! link is one argument after `--`, never shell text.

use dsa_host_core::follower::ServiceStarts;
use dsa_transport::Connector;

use super::Log;

/// The build the follower names itself by.
const BUILD: &str = "dsa-devices links";

pub use dsa_host_core::links::{HostBrowser, LinkOpener};

/// Watches the links of the user's Android through `connector` and opens each with `opener`,
/// until `stop` is set.
pub fn follow(
    mut connector: Box<dyn Connector>,
    mut starts: Box<dyn ServiceStarts>,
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
    fn fr9_links_that_are_not_web_links_never_reach_xdg_open() {
        for url in [
            "file:///etc/passwd",
            "/usr/bin/xterm",
            "javascript:alert(1)",
            "--help",
            "smb://server/share",
        ] {
            assert!(HostBrowser.open(url).is_err(), "{url} was let through");
        }
    }
}

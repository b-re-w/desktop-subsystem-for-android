//! The ports of Android's apps that the user opened at the host's localhost
//! ([`dsx_api::guest_ports`]): every port is closed until the user opens it, and a port is an
//! app's, by its package name.
//!
//! The choices are kept for each user and given to that user's Android ([`apply`]), which has the
//! kernel's process follow them. An app that is uninstalled takes its choices along ([`follow`]):
//! the same name installed later is asked for anew.

use std::sync::Arc;

use dsa_protocol::host_api::types::{ErrorCode, GuestPort, SetGuestPort};
use dsx_api::guest_ports::asked;
pub use dsx_api::guest_ports::Port;

use crate::android_api::AndroidUser;
use crate::android_settings::AndroidSettings;
use crate::settings::SettingsStore;

/// Whether an app's port is open until the user says otherwise.
pub const OPEN_BY_DEFAULT: bool = false;

/// Is told the packages that are not installed any more and had ports with a choice.
pub type ForgetPorts = Arc<dyn Fn(&[String]) + Send + Sync>;

/// Has `android`, the Android of `user`, follow what the user chose in `store`.
pub fn apply(android: &dyn AndroidUser, store: &dyn SettingsStore, user: &str) {
    match store.localhost_ports(user) {
        Ok(choices) => android.set_localhost_ports(choices),
        Err(why) => eprintln!("localhost ports: what {user} chose cannot be read: {why}"),
    }
}

/// [`apply`] for an Android made just now, and has `store` forget what was chosen for each app
/// that is uninstalled from then on, or was while nobody looked.
pub fn follow(android: &dyn AndroidUser, store: &Arc<dyn SettingsStore>, user: &str) {
    apply(android, store.as_ref(), user);
    let (store, user) = (Arc::clone(store), user.to_owned());
    android.forget_localhost_ports_by(Arc::new(move |packages| {
        if let Err(why) = store.forget_localhost_ports(&user, packages) {
            eprintln!("localhost ports: what {user} chose for an uninstalled app stays: {why}");
        }
    }));
}

/// Keeps what `set` asks for in `store` for `user`, whose ports are `listed` now, and has
/// `android` follow it. An error is what to answer: what is wrong with the request, or why it
/// cannot be kept.
pub fn change(
    android: &dyn AndroidUser,
    store: &dyn SettingsStore,
    user: &str,
    listed: &[GuestPort],
    set: &SetGuestPort,
) -> Result<(), (ErrorCode, String)> {
    let (port, choice) = asked(set).map_err(|why| (ErrorCode::InvalidSetting, why))?;
    let known = (listed.iter()).any(|it| {
        (it.port, it.udp) == (set.port, set.udp)
            && it.changeable
            && !set.owner.is_empty()
            && it.owner == set.owner
    });
    if !known {
        return Err((
            ErrorCode::InvalidSetting,
            format!(
                "no app {:?} listens on port {port}, so it cannot be opened or closed",
                set.owner
            ),
        ));
    }
    (store.set_localhost_port(user, &set.owner, port, choice))
        .map_err(|why| (ErrorCode::Unavailable, why))?;
    apply(android, store, user);
    Ok(())
}

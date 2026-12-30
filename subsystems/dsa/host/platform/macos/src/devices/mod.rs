//! The Mac's devices and settings, lent to the apps in the user's Android.
//!
//! Each device has a platform-neutral half in the shared device layer, `dsx_hal` (the guest's
//! port, the rules, the messages), and a Mac half that reaches the framework for it: most in
//! `dsx_hal` too (each device's `host`), re-exported here under its name, the rest here:
//!
//! ```text
//! location           CoreLocation                     [`location`]
//! printing           PDFKit and NSPrintOperation      [`print`], [`print_jobs`]
//! passkeys           AuthenticationServices           `passkeys`, [`passkey_ceremonies`]
//! web links          /usr/bin/open                    [`links`]
//! controllers        the GameController framework     [`gamepads`], [`front`]
//! permissions        AVFoundation's prompts           [`permissions`]
//! settings           time zone, languages, format,    [`settings`]
//!                    dark mode, accent color and
//!                    text size
//! folders            the user's home folders          [`shared_folders`]
//! speech             AVSpeechSynthesizer and          [`language`]
//!                    SFSpeechRecognizer
//! spelling           NSSpellChecker                   [`language`]
//! address lookups    the boundaries in the bundle     [`dsa_host_core::geocode::serve_boundaries`]
//! sharing            NSSharingServicePicker           [`share`]
//! ```
//!
//! The devices run in the user's device lender (`dsa-devices`), a launchd agent of its own in
//! the user's login session, where macOS asks the user for the camera, the microphone and the
//! location. [`start_followers`] follows the local API for them. The guest's sound, cameras,
//! sensors and video are the kernel's process's own (`dsx_process::devices`). The folders belong to `dsa-hostd`, which runs as the user and serves them
//! with the user's own rights.
//!
//! Nothing here takes the host down. A device the Mac does not have, or one the user did not
//! allow, is logged; the guest sees no such device, and everything else goes on.

pub mod front;
#[cfg(target_os = "macos")]
pub mod gamepads;
pub mod language;
pub mod links;
#[cfg(target_os = "macos")]
pub use dsx_hal::location::host as location;
pub mod passkey_ceremonies;
#[cfg(target_os = "macos")]
pub use dsx_base::permissions;
#[cfg(target_os = "macos")]
pub mod print_jobs;
pub mod settings;
pub mod share;
#[cfg(target_os = "macos")]
pub use dsx_files::file_share::host as shared_folders;
#[cfg(target_os = "macos")]
pub mod passkeys;
#[cfg(target_os = "macos")]
pub mod prefs_watch;
#[cfg(target_os = "macos")]
pub mod print;

use std::sync::Arc;

use dsa_transport::Connector;

pub use dsa_host_core::follower::{spawn, Log};

/// Makes a new connection to the local API for each follower.
pub type ConnectorFactory = Arc<dyn Fn() -> Box<dyn Connector> + Send + Sync>;

/// What tells a follower that the service listens again on the local API's socket `socket`:
/// the socket appearing in its folder.
#[cfg(target_os = "macos")]
pub fn starts(socket: &std::path::Path) -> Box<dyn dsa_host_core::follower::ServiceStarts> {
    Box::new(dsa_host_unix::socket_starts::SocketStarts::new(
        socket.to_path_buf(),
    ))
}

/// The build each device names itself by.
pub fn build(device: &str) -> String {
    format!("dsa-devices {} {device}", crate::VERSION)
}

/// Which of the lender's parts to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Followers {
    pub location: bool,
    pub print: bool,
    pub links: bool,
    pub settings: bool,
    pub gamepads: bool,
    pub passkeys: bool,
    /// Speech synthesis, speech recognition and spell checking for Android.
    pub language: bool,
    /// The address lookups of the apps in Android.
    pub geocoding: bool,
    /// What the apps in Android share with the Mac.
    pub share: bool,
}

impl Default for Followers {
    fn default() -> Followers {
        Followers {
            location: true,
            print: true,
            links: true,
            settings: true,
            gamepads: true,
            passkeys: true,
            language: true,
            geocoding: true,
            share: true,
        }
    }
}

#[cfg(target_os = "macos")]
pub use lender::start_followers;

#[cfg(target_os = "macos")]
mod lender {
    use std::sync::Arc;
    use std::thread::JoinHandle;

    use dsa_transport::Stop;

    use super::{build, spawn, starts, ConnectorFactory, Followers, Log};
    use crate::host_config::UserFolders;

    /// Follows the local API for the devices it carries (the location, print jobs, passkey
    /// ceremonies, web links, the user's settings and the game controllers) until `stop`,
    /// each on a thread of its own with its own connection. What the guest's kernel lends for them
    /// comes on sockets in the folder of `user`'s that the guest's ports are relayed to.
    pub fn start_followers(
        connect: ConnectorFactory,
        socket: std::path::PathBuf,
        user: &UserFolders,
        which: Followers,
        stop: &Stop,
        log: &Log,
    ) -> Vec<JoinHandle<()>> {
        let mut threads = Vec::new();
        if which.location {
            let (mut connector, mut starts, stop, log) =
                (connect(), starts(&socket), stop.clone(), Arc::clone(log));
            threads.extend(spawn("dsa-location", &Arc::clone(&log), move || {
                let mut provider = super::location::CoreLocation::new(
                    dsa_host_core::IDENTITY.short,
                    crate::objc::ON_MAIN,
                );
                let line = move |line: &str| log(line);
                dsa_host_core::location::follow(
                    &mut *connector,
                    &mut *starts,
                    &build("location"),
                    &mut provider,
                    &stop,
                    &line,
                )
            }));
        }
        if which.print {
            let (connector, starts, stop, log) =
                (connect(), starts(&socket), stop.clone(), Arc::clone(log));
            let links = user.relay_dir();
            threads.extend(spawn("dsa-print", &Arc::clone(&log), move || {
                let print: super::print_jobs::Print = Arc::new(super::print::print);
                super::print_jobs::serve(connector, starts, print, stop, log, &links)
            }));
        }
        if which.passkeys {
            let (connector, starts, stop, log) =
                (connect(), starts(&socket), stop.clone(), Arc::clone(log));
            threads.extend(spawn("dsa-passkeys", &Arc::clone(&log), move || {
                let perform: super::passkey_ceremonies::Perform =
                    Arc::new(super::passkeys::perform);
                super::passkey_ceremonies::serve(connector, starts, perform, stop, log)
            }));
        }
        if which.geocoding {
            let (connector, starts, stop, log) =
                (connect(), starts(&socket), stop.clone(), Arc::clone(log));
            threads.extend(spawn("dsa-geocode", &Arc::clone(&log), move || {
                dsa_host_core::geocode::serve_follower(connector, starts, stop, log)
            }));
        }
        if which.share {
            let (connector, starts, stop, log) =
                (connect(), starts(&socket), stop.clone(), Arc::clone(log));
            threads.extend(spawn("dsa-share", &Arc::clone(&log), move || {
                super::share::serve(connector, starts, stop, log)
            }));
        }
        if which.links {
            let (connector, starts, stop, log) =
                (connect(), starts(&socket), stop.clone(), Arc::clone(log));
            threads.extend(spawn("dsa-links", &Arc::clone(&log), move || {
                super::links::follow(connector, starts, &mut super::links::HostBrowser, stop, log)
            }));
        }
        if which.settings {
            let (connector, stop, log) = (connect(), stop.clone(), Arc::clone(log));
            let socket = socket.clone();
            threads.extend(spawn("dsa-settings", &Arc::clone(&log), move || {
                let mut source = super::settings::MacSettingsSource::new();
                let line = move |line: &str| log(line);
                dsa_host_core::system_settings::follow(
                    connector,
                    &build("settings"),
                    &mut source,
                    Box::new(dsa_host_unix::socket_starts::SocketStarts::new(socket)),
                    &stop,
                    &line,
                )
            }));
        }
        if which.language {
            let (mut connector, mut starts, stop, log) =
                (connect(), starts(&socket), stop.clone(), Arc::clone(log));
            threads.extend(spawn("dsa-language", &Arc::clone(&log), move || {
                use dsa_host_core::language::server::{serve, Backends};
                use dsa_host_core::language::{SpeechRecognizer, SpeechSynthesizer, SpellChecker};
                let backends = Backends {
                    speech: Box::new(|| {
                        Box::new(super::language::MacSpeech::new()) as Box<dyn SpeechSynthesizer>
                    }),
                    recognition: Box::new(|| {
                        Box::new(super::language::MacRecognition) as Box<dyn SpeechRecognizer>
                    }),
                    spelling: Box::new(|| {
                        Box::new(super::language::MacSpelling) as Box<dyn SpellChecker>
                    }),
                };
                serve(
                    &mut *connector,
                    &mut *starts,
                    &build("language"),
                    backends,
                    &stop,
                    log,
                )
            }));
        }
        if which.gamepads {
            // The controllers and the app in front are heard as they change: GameController
            // and NSWorkspace call back on the main queue, and the carrier waits on what they
            // say and on the service.
            let (signals, waits) = dsa_host_core::gamepads::pad_signals();
            super::gamepads::start(signals.clone());
            let keeps_focus: super::front::KeepsFocus = {
                let connect = Arc::clone(&connect);
                Arc::new(move || {
                    let mut connector = connect();
                    dsa_host_core::host_api::HostApiClient::connect(
                        &mut *connector,
                        &build("gamepads"),
                        std::time::Duration::from_secs(5),
                    )
                    .and_then(|mut client| client.app_window_settings())
                    .map(|apps| dsa_host_core::app_windows::keep_focus_packages(&apps))
                    .unwrap_or_default()
                })
            };
            super::front::follow(signals, keeps_focus);
            let (connect, mut starts, stop, log) = (
                Arc::clone(&connect),
                starts(&socket),
                stop.clone(),
                Arc::clone(log),
            );
            threads.extend(spawn("dsa-gamepads", &Arc::clone(&log), move || {
                let line = move |line: &str| log(line);
                let mut connector = move || connect();
                let motors = super::gamepads::motors();
                let mut rumble =
                    |pad_id: u32, strong: u16, weak: u16| motors.rumble(pad_id, strong, weak);
                dsa_host_core::gamepads::follow_events(
                    &mut connector,
                    &mut *starts,
                    &build("gamepads"),
                    waits,
                    &stop,
                    &mut rumble,
                    &line,
                )
            }));
        }
        threads
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr26_the_lender_runs_every_device_unless_told_otherwise() {
        let all = Followers::default();
        assert!(all.location && all.print && all.links && all.settings && all.gamepads);
        assert!(all.passkeys);
        assert!(all.language);
        assert!(all.geocoding && all.share);
        assert!(build("camera").starts_with("dsa-devices "));
        assert!(build("camera").ends_with(" camera"));
    }
}

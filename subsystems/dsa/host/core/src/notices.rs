//! What the user is told while something of Android waits for the internet, by the program that keeps their windows.
//!
//! The service has no session of the user's, so it keeps each notice for them ([`crate::session::Session::notices`]).
//! Every host's window manager watches those ([`follow_in_background`]) and shows each with its own program, which
//! [`shown`] ends then.

use std::process::ExitCode;

use dsa_transport::Connector;
use dsx_window::notice::{self, Own};
use dsx_window::widget_windows::ScreenRect;

use crate::follower::{Log, ServiceStarts};
use crate::host_api::Dsa;
use crate::ui_language::UiLanguage;

/// Shows the notice that this program was started for, and gives what it ends with. None when it was started for
/// something else, so a window manager asks this before it does anything. `window_of` says where the window of a task
/// is, on a host where a notice is shown over it.
pub fn shown(
    language: fn() -> UiLanguage,
    window_of: fn(&str, u64) -> Option<ScreenRect>,
) -> Option<ExitCode> {
    let words: Vec<_> = std::env::args_os().skip(1).collect();
    let (word, about) = words.split_first()?;
    let own = || Own {
        name: "DSA",
        language: language(),
        window_of,
    };
    (word == notice::WORD).then(|| notice::run(about, &own()))
}

/// Shows the user's notices from now on, for as long as the window manager runs.
pub fn follow_in_background(
    connector: Box<dyn Connector>,
    starts: Box<dyn ServiceStarts>,
    build: String,
    log: Log,
) {
    let begun = dsx_api::notices::follow_in_background::<Dsa>(
        connector,
        starts,
        build,
        std::sync::Arc::clone(&log),
    );
    if let Err(why) = begun {
        log(&format!(
            "the user will not be told what waits for the internet: {why}"
        ));
    }
}

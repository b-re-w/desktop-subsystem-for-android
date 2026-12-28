//! What the user is told while something of Android waits for the internet, by the program that keeps their windows.
//!
//! The service has no session of the user's, so it keeps each notice for them ([`crate::session::Session::notices`]).
//! Every host's window manager watches those ([`follow_in_background`]) and shows each with its own program, which
//! [`shown`] ends then.

use std::process::ExitCode;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use dsa_transport::Connector;
use dsx_files::folder::Bringing;
use dsx_window::notice::{self, About, Own};
use dsx_window::notice_board::Board;
use dsx_window::notice_waiting;
use dsx_window::widget_windows::ScreenRect;

use crate::follower::{Log, ServiceStarts};
use crate::host_api::Dsa;
use crate::ui_language::UiLanguage;

/// Who a program of Android is to the user: its app's name, and the task whose window it has, or 0.
type AppOf = Box<dyn Fn(&str) -> Option<(String, u64)> + Send + Sync>;

/// Where the programs of the user's Android are told of that wait for a part of its system. A start is made before
/// its session is, which says here who is told, and what the programs are ([`crate::session::Session::tells_of`]).
#[derive(Default)]
pub struct WaitingApps {
    told: OnceLock<(Arc<Board>, AppOf)>,
    /// Of each image that Android runs from, or did.
    looks: Mutex<Vec<notice_waiting::Looks>>,
}

impl WaitingApps {
    pub(crate) fn tell_on(
        &self,
        board: Arc<Board>,
        app_of: impl Fn(&str) -> Option<(String, u64)> + Send + Sync + 'static,
    ) {
        let _ = self.told.set((board, Box::new(app_of)));
    }

    /// Has the user told of the apps that wait for what `by` brings, which they may have tried again or close. `log`
    /// hears of every program that waits: one of Android's own is nothing that the user could close.
    pub fn follow(
        self: &Arc<Self>,
        by: &Arc<Bringing>,
        log: impl Fn(&str) + Send + Sync + 'static,
    ) {
        let Some((board, _)) = self.told.get() else {
            return;
        };
        let its = Arc::clone(self);
        let looks = notice_waiting::tell_on(board, by, move |waiter| {
            log(&format!(
                "direct-mapped: Android's {} (process {}) waits for a part of the system disk that cannot come now",
                waiter.name, waiter.seen
            ));
            let (_, app_of) = its.told.get()?;
            let (name, number) = app_of(&waiter.name)?;
            Some(About::Waits {
                name,
                guest: String::new(),
                number,
                at_terminal: false,
            })
        });
        let mut all = self.all_looks();
        all.retain(|one| !one.is_over());
        all.push(looks);
    }

    fn all_looks(&self) -> std::sync::MutexGuard<'_, Vec<notice_waiting::Looks>> {
        self.looks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The user opened an app, or a window opened or closed: who is told of is another by now.
    pub(crate) fn look_again(&self) {
        // Without the lock: it asks the session, which may be about to say this once more.
        let looks = self.all_looks().clone();
        looks.iter().for_each(notice_waiting::Looks::look_again);
    }
}

/// Whether a process that the kernel calls `name` is one of the app `package`: Android calls it by the last 15 letters
/// of its name, which is the package's, and for another process of the app a colon and more after that.
pub(crate) fn is_of_app(name: &str, package: &str) -> bool {
    /// How long the kernel's names are at the most.
    const LONGEST: usize = 15;
    let begins = name.split(':').next().unwrap_or(name);
    match name.len() < LONGEST {
        true => begins == package,
        false => begins.len() > 3 && package.ends_with(begins),
    }
}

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
    let begun =
        dsx_api::notices::follow_in_background::<Dsa>(connector, starts, build, Arc::clone(&log));
    if let Err(why) = begun {
        log(&format!(
            "the user will not be told what waits for the internet: {why}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr37_a_program_that_waits_is_known_by_its_app() {
        assert!(is_of_app("com.a.notes", "com.a.notes"));
        assert!(is_of_app("com.a.notes:up", "com.a.notes"));
        assert!(is_of_app(
            "ndroid.deskclock".get(1..).unwrap(),
            "com.android.deskclock"
        ));
        assert!(is_of_app(".soundrecorder:", "com.android.soundrecorder"));
        // Android's own, and what only ends like one.
        for name in [
            "system_server",
            "surfaceflinger",
            "zygote64",
            "notes",
            "com.android.x:y",
        ] {
            assert!(!is_of_app(name, "com.a.notes"), "{name}");
        }
    }
}

//! The apps of a guest that keep running with no window, and their media sessions, as the
//! window layer shows them: in the notification area, in the media controls and in the media
//! buttons of their windows.
//!
//! An app that runs a foreground service (music playback, a download, a VPN) keeps running
//! after its last window closes. A phone shows such an app in its status bar, which the guest
//! has none of; the host shows it instead, so the user can see that it runs and stop it.

use crate::media::Playback;

/// The most actions of a notification the host keeps. A phone shows at most three; the room
/// is for apps that set more than it shows.
pub const MAX_ACTIONS: usize = 8;

/// An app that runs a foreground service, with the notification the service keeps shown.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BackgroundApp {
    pub package_name: String,
    pub app_label: String,
    /// A PNG image; empty for none.
    pub icon_png: Vec<u8>,
    pub title: String,
    pub text: String,
    /// The notification's action titles, in its order.
    pub actions: Vec<String>,
}

impl BackgroundApp {
    /// The name the app goes by: its label, or its package when it has none.
    pub fn display_name(&self) -> &str {
        crate::tasks::app_name(&self.app_label, &self.package_name)
    }
}

/// An app's active media session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MediaSession {
    pub package_name: String,
    pub app_label: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// A PNG image; empty for none.
    pub art_png: Vec<u8>,
    pub playback: Playback,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_next: bool,
    pub can_previous: bool,
}

/// What a window's media buttons show of the session.
impl crate::media::MediaLook for MediaSession {
    fn playback(&self) -> Playback {
        self.playback
    }

    fn can_play(&self) -> bool {
        self.can_play
    }

    fn can_pause(&self) -> bool {
        self.can_pause
    }

    fn can_next(&self) -> bool {
        self.can_next
    }

    fn can_previous(&self) -> bool {
        self.can_previous
    }
}

/// A change to the apps that run in the background, as a watcher hears it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundEvent {
    /// The app is new, or replaces what was known of it.
    App(BackgroundApp),
    /// The package runs no foreground service any more.
    AppRemoved { package_name: String },
    /// The session is new, or replaces the package's earlier one.
    Media(MediaSession),
    /// The package has no active media session any more.
    MediaRemoved { package_name: String },
}

/// What the user does with an app that runs in the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundCommand {
    /// Opens its window, as clicking its notification does.
    Open,
    /// Runs the notification's action with this index.
    Action(u32),
    /// Ends the app: the guest stops its package.
    Stop,
}

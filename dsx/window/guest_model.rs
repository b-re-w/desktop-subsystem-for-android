//! What one guest gives the window layer: its name, the numbers of its display and the facts
//! about its apps.
//!
//! They are facts about a guest, not rules of the window system, so the window layer never
//! holds them as constants. A subsystem fills a [`GuestModel`] once, as a `const`, and hands a
//! reference to it to the code that needs it. It is a few numbers, names and lists, and `Copy`,
//! so nothing is looked up or allocated for it.

use crate::compositor::display_model::DisplayModel;
use crate::compositor::window_menu::GuestMenu;

/// What a guest says of its apps that the window layer works with.
#[derive(Debug, Clone, Copy)]
pub struct AppModel {
    /// The guest's own rule for the name of one of its apps (a package). The host's rules for
    /// a file's name come on top of it ([`AppModel::is_valid_package`]).
    pub is_package: fn(&str) -> bool,
    /// The apps whose windows are scaled the system way unless the user chose otherwise: apps
    /// that break when their density changes while they run.
    pub system_scaled_by_default: &'static [&'static str],
    /// The apps whose tasks draw in the title bar unless the user chose otherwise.
    pub title_bar_contract_by_default: &'static [&'static str],
    /// The apps of [`AppModel::title_bar_contract_by_default`] that put their top bar in the
    /// title bar themselves once their windows get the guest's own desktop caption insets.
    pub desktop_caption_apps: &'static [&'static str],
    /// The apps that start below the title bar unless the user chose otherwise.
    pub below_title_bar_by_default: &'static [&'static str],
    /// Whether the guest's framework can give a task a new density without relaunching its
    /// activity, which the System (forced) scaling needs to do what it says.
    pub forced_density: bool,
}

impl AppModel {
    /// Whether `name` names one of the guest's apps and may name the files the host keeps for
    /// it ([`crate::app_windows::is_valid_package`]).
    pub fn is_valid_package(&self, name: &str) -> bool {
        crate::app_windows::is_valid_package(self.is_package, name)
    }
}

/// Everything one guest gives the window layer.
#[derive(Debug, Clone, Copy)]
pub struct GuestModel {
    /// The guest's name as people call it, which a message puts where it means the guest.
    pub name: &'static str,
    /// The product's name, which a window of the guest's own system without a name goes by.
    pub product: &'static str,
    /// The name of the guest's own system among its apps (a package): a dialog of the system
    /// that is about no app has it.
    pub system_app: &'static str,
    /// The numbers of the guest's display.
    pub display: DisplayModel,
    /// What the guest says of its apps.
    pub apps: AppModel,
    /// Whether the guest follows where its windows are on the host's desktop and how they are
    /// shown ([`crate::window_words::WindowPlace`]): its windows report it then, and only then.
    pub follows_windows: bool,
    /// Whether its apps draw at any scale the desktop has, as desktop apps do. Otherwise a
    /// desktop with a scale between two whole ones shows its windows at a whole one, scaled.
    pub fractional_scales: bool,
    /// Whether a frame on the GPU is in a buffer of the app that drew it: the app draws in it
    /// again only once the desktop is done with it, sends each frame once, and is not trusted to
    /// say what its buffer is. Otherwise frames are in images of the product's own renderer.
    pub apps_own_buffers: bool,
    /// Whether its windows give the desktop their app's icon. Otherwise the desktop finds it by
    /// the app's name, in what the product installs there.
    pub gives_icons: bool,
    /// Whether the guest types with the keyboard itself: it is told which key is down by its
    /// place and what the user's layout types, and only an input method's text comes as text.
    /// Its apps have every key then, F11 among them, which a desktop app takes for full screen
    /// itself. Otherwise a key that types comes as its character, any other as a key event, and
    /// F11 is the window's.
    pub types_itself: bool,
    /// Whether an app may refuse to close: the user's close is a question then, as a desktop app
    /// that asks whether to save takes it, and the window stays until the app closes it.
    /// Otherwise the window closes at once and the guest ends the task.
    pub apps_decide_to_close: bool,
    /// What its windows' menu offers beside the desktop's own items.
    pub menu: GuestMenu,
}

impl GuestModel {
    /// Whether a dialog of the system reported under `package` shows the product's own icon in
    /// the host's window lists: it is about no app. One about an app shows that app's.
    pub fn dialog_shows_product(&self, package: &str) -> bool {
        package == self.system_app
    }
}

/// A guest for the tests: the display numbers the traces were taken with, and apps with no
/// list of their own.
#[cfg(test)]
pub(crate) const TEST_GUEST: GuestModel = GuestModel {
    name: "Guest",
    product: "Desktop Subsystem for Guests",
    system_app: "guest",
    display: crate::compositor::display_model::TRACED,
    apps: AppModel {
        is_package: test_package,
        system_scaled_by_default: &[],
        title_bar_contract_by_default: &[],
        desktop_caption_apps: &[],
        below_title_bar_by_default: &[],
        forced_density: true,
    },
    follows_windows: false,
    fractional_scales: false,
    apps_own_buffers: false,
    gives_icons: false,
    types_itself: false,
    apps_decide_to_close: false,
    menu: GuestMenu::WHOLE,
};

/// A test guest's rule for an app's name: two or more dot-separated parts, each an ASCII letter
/// followed by letters, digits and underscores.
#[cfg(test)]
fn test_package(name: &str) -> bool {
    let parts: Vec<&str> = name.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|part| {
            part.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

//! A user's window settings for each app: whether the app's windows may be resized, the size
//! they open at, how the app follows its window to a monitor of another scale, where its full
//! screen shows and whether the pointer at the top edge brings out its full screen title bar,
//! where its top bar goes (below the title bar, or up into it), and whether it keeps the input
//! focus inside the guest while its window is not the active one (the Games page's "keep game
//! focus").
//!
//! The settings apps and the subsystem's command line change them through the local API; the
//! service keeps them beside the user's other settings, and the user's window manager reads
//! them when an app's window opens. An app with the defaults (resizable, opening at the size
//! the guest gives its task, scaling its own way, under the unified title bar) has no entry.
//!
//! Which apps take another default than the rest is the guest's to say: the lists of a
//! [`GuestModel`]'s [`AppModel`](crate::guest_model::AppModel) are handed to the rules that
//! read them.

use dsx_protocol::host_api::types;
use serde::{Deserialize, Serialize};

use crate::guest_model::GuestModel;
use crate::tasks::FullScreenRequest;

/// What a task's window does on a monitor of another scale, once the user's choice and the
/// app's own say are taken together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalingMode {
    /// The task takes each monitor's density.
    App,
    /// The task keeps its density and the window is scaled.
    System,
}

/// Whether `name` names one of the guest's apps and may name the files the host keeps for it:
/// the guest's own rule for an app's name (`is_package`), and a first part no host keeps for a
/// device ([`dsx_files::safe_paths::is_device_name`]), so a name is refused alike on every host.
pub fn is_valid_package(is_package: fn(&str) -> bool, name: &str) -> bool {
    is_package(name)
        && !dsx_files::safe_paths::is_device_name(name.split('.').next().unwrap_or(name))
}

/// How an app follows its window to a monitor of another scale, as a user chooses it, the way
/// a desktop lets a user choose who performs the high DPI scaling of a desktop program. The
/// default and [`DpiScaling::System`] never restart the app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DpiScaling {
    /// [`DpiScaling::System`] for an app the guest scales the system way by default
    /// ([`DpiScaling::default_for`]); for any other, [`DpiScaling::App`] for an app whose
    /// activity says it handles a change of density itself, [`DpiScaling::System`] for one
    /// that does not.
    #[default]
    Auto,
    /// The task takes the new monitor's density, and the app redraws at it: its text stays
    /// sharp. An app that does not say it handles a change of density is given it too: the
    /// guest recreates its activity, which restores its saved state (scroll position, typed
    /// text), so it may redraw briefly when it moves, as a desktop program does with
    /// "application".
    App,
    /// The task keeps its density, and the window manager scales the window's picture to the
    /// new monitor, so the app keeps its size on the screen. Scaled up, text can look a little
    /// soft.
    System,
    /// The app is given the new density without a restart, even though it does not say it
    /// handles one: the guest's framework, where it can ([`AppModel::forced_density`](crate::guest_model::AppModel::forced_density)), is told
    /// to treat a change of density as handled by the task's activity instead of relaunching
    /// it, and the app's process
    /// converts the pixel sizes its views took at the old density (layout parameters, padding,
    /// text, drawables) to the new one. Its window then follows its monitor as
    /// [`DpiScaling::App`] does. A size the app keeps in its own fields stays at the old density
    /// until the app reads it again, which is why it is a choice per app and never a default. On
    /// an image whose framework cannot do it ([`DpiScaling::mode_on`]), it works as
    /// [`DpiScaling::System`] does.
    SystemForced,
}

impl DpiScaling {
    /// Every choice, in the order the settings apps list them.
    pub const ALL: [DpiScaling; 4] = [
        DpiScaling::Auto,
        DpiScaling::App,
        DpiScaling::System,
        DpiScaling::SystemForced,
    ];

    /// The name the command line takes and prints for the choice.
    pub fn name(self) -> &'static str {
        match self {
            DpiScaling::Auto => "auto",
            DpiScaling::App => "app",
            DpiScaling::System => "system",
            DpiScaling::SystemForced => "system-forced",
        }
    }

    /// The choice `name` names, as [`DpiScaling::name`] gives it.
    pub fn from_name(name: &str) -> Option<DpiScaling> {
        DpiScaling::ALL
            .into_iter()
            .find(|scaling| scaling.name() == name)
    }

    /// What [`DpiScaling::Auto`] is for `package`: [`DpiScaling::System`] for an app the guest
    /// scales the system way by default ([`AppModel::system_scaled_by_default`](crate::guest_model::AppModel::system_scaled_by_default)), else
    /// [`DpiScaling::Auto`] itself, which follows what the app's activity says of a change of
    /// density ([`DpiScaling::mode`]).
    pub fn default_for(guest: &GuestModel, package: &str) -> DpiScaling {
        if guest.apps.system_scaled_by_default.contains(&package) {
            DpiScaling::System
        } else {
            DpiScaling::Auto
        }
    }

    /// This choice for `package`, with [`DpiScaling::Auto`] as the guest's choice for that app.
    pub fn resolved_for(self, guest: &GuestModel, package: &str) -> DpiScaling {
        match self {
            DpiScaling::Auto => DpiScaling::default_for(guest, package),
            chosen => chosen,
        }
    }

    /// What the window of a task of `package` does with this choice, for a task whose top
    /// activity does (`handles_density_change`) or does not say it handles a change of
    /// density itself: what [`DpiScaling::mode`] says of [`DpiScaling::resolved_for`].
    pub fn mode_for(
        self,
        guest: &GuestModel,
        package: &str,
        handles_density_change: bool,
    ) -> ScalingMode {
        self.resolved_for(guest, package)
            .mode(guest, handles_density_change)
    }

    /// [`DpiScaling::mode_for`] on a guest that can (`forced_density_available`) or cannot
    /// give a task a new density without relaunching its activity. Where it cannot,
    /// [`DpiScaling::SystemForced`] works as [`DpiScaling::System`] does: following the
    /// monitor there would restart the app, which is what the user chose it to avoid. Every
    /// other choice is as [`DpiScaling::mode_for`] says.
    pub fn mode_on(
        self,
        guest: &GuestModel,
        package: &str,
        handles_density_change: bool,
        forced_density_available: bool,
    ) -> ScalingMode {
        match self.resolved_for(guest, package) {
            DpiScaling::SystemForced if !forced_density_available => ScalingMode::System,
            resolved => resolved.mode(guest, handles_density_change),
        }
    }

    /// Whether the density requests of a task of `package` with this choice go out forced
    /// (the guest gives the density without relaunching the activity): for
    /// [`DpiScaling::SystemForced`] on a guest that can, and for nothing else.
    pub fn forced_on(
        self,
        guest: &GuestModel,
        package: &str,
        forced_density_available: bool,
    ) -> bool {
        guest.apps.forced_density
            && forced_density_available
            && self.resolved_for(guest, package) == DpiScaling::SystemForced
    }

    /// What a task's window does with this choice, for a task whose top activity does
    /// (`handles_density_change`) or does not say it handles a change of density itself, and
    /// whose app is outside [`AppModel::system_scaled_by_default`](crate::guest_model::AppModel::system_scaled_by_default) ([`DpiScaling::mode_for`]
    /// takes the list into account).
    ///
    /// The guest relaunches an activity that does not say it handles a change of density when
    /// its density changes, and the default must never restart an app. So
    /// [`DpiScaling::Auto`] gives another density only to an activity that says it handles
    /// one. [`DpiScaling::App`] is the user's explicit choice to stay sharp at the cost of
    /// that relaunch, so it gives the new density to any app. [`DpiScaling::SystemForced`]
    /// gives it too, without the relaunch, on a guest whose framework can
    /// ([`AppModel::forced_density`](crate::guest_model::AppModel::forced_density); [`DpiScaling::mode_on`] falls back to
    /// [`DpiScaling::System`] where a task cannot).
    pub fn mode(self, guest: &GuestModel, handles_density_change: bool) -> ScalingMode {
        match self {
            DpiScaling::App => ScalingMode::App,
            DpiScaling::Auto if handles_density_change => ScalingMode::App,
            DpiScaling::SystemForced if guest.apps.forced_density => ScalingMode::App,
            DpiScaling::Auto | DpiScaling::System | DpiScaling::SystemForced => ScalingMode::System,
        }
    }

    fn from_wire(value: i32) -> DpiScaling {
        match types::DpiScaling::try_from(value) {
            Ok(types::DpiScaling::App) => DpiScaling::App,
            Ok(types::DpiScaling::System) => DpiScaling::System,
            Ok(types::DpiScaling::SystemForced) => DpiScaling::SystemForced,
            Ok(types::DpiScaling::Auto) | Err(_) => DpiScaling::Auto,
        }
    }

    fn to_wire(self) -> i32 {
        match self {
            DpiScaling::Auto => types::DpiScaling::Auto,
            DpiScaling::App => types::DpiScaling::App,
            DpiScaling::System => types::DpiScaling::System,
            DpiScaling::SystemForced => types::DpiScaling::SystemForced,
        }
        .into()
    }
}

/// Where a window shows an app that asks to fill the screen, as a user chooses it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FullScreenPlace {
    /// As the default says: for one app, the user's choice for every app
    /// ([`FullScreenDefaults`]); for every app, what the window layer does without a choice.
    #[default]
    Default,
    /// On the whole screen: the window fills its monitor with no title bar. Alt pressed and
    /// released brings the bar out, so minimize and close stay in reach, and so does the
    /// pointer at the top edge where the user turned that on ([`top_edge_reveals`]).
    Screen,
    /// Inside the window: it keeps its size and its title bar, and the app fills it with no
    /// title band of its own.
    Window,
}

impl FullScreenPlace {
    /// Every choice, in the order the settings apps list them.
    pub const ALL: [FullScreenPlace; 3] = [
        FullScreenPlace::Default,
        FullScreenPlace::Screen,
        FullScreenPlace::Window,
    ];

    /// The name the command line takes and prints for the choice.
    pub fn name(self) -> &'static str {
        match self {
            FullScreenPlace::Default => "default",
            FullScreenPlace::Screen => "screen",
            FullScreenPlace::Window => "window",
        }
    }

    /// The choice `name` names, as [`FullScreenPlace::name`] gives it.
    pub fn from_name(name: &str) -> Option<FullScreenPlace> {
        FullScreenPlace::ALL
            .into_iter()
            .find(|place| place.name() == name)
    }

    /// This choice, or `default` when it leaves the choice to the default.
    pub fn or(self, default: FullScreenPlace) -> FullScreenPlace {
        match self {
            FullScreenPlace::Default => default,
            chosen => chosen,
        }
    }

    pub fn from_wire(value: i32) -> FullScreenPlace {
        match types::FullScreenPlace::try_from(value) {
            Ok(types::FullScreenPlace::Screen) => FullScreenPlace::Screen,
            Ok(types::FullScreenPlace::Window) => FullScreenPlace::Window,
            Ok(types::FullScreenPlace::Default) | Err(_) => FullScreenPlace::Default,
        }
    }

    pub fn to_wire(self) -> i32 {
        match self {
            FullScreenPlace::Default => types::FullScreenPlace::Default,
            FullScreenPlace::Screen => types::FullScreenPlace::Screen,
            FullScreenPlace::Window => types::FullScreenPlace::Window,
        }
        .into()
    }
}

/// The user's full screen choices for every app, one for each kind of request, which an
/// app's own choice overrides.
///
/// A clear request (a video player's full screen button, a game that starts full screen)
/// fills the whole screen unless the user chose otherwise. An app that only hides its bars
/// (a feed of short videos) stays inside its window: the user opened it as a window, and the
/// app did not ask to leave it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FullScreenDefaults {
    /// Where a clear full screen request is shown.
    pub fullscreen: FullScreenPlace,
    /// Where an app that hides both its bars alone is shown.
    pub immersive: FullScreenPlace,
    /// Whether a window that fills its monitor shows its title bar when the pointer reaches
    /// the top edge ([`top_edge_reveals`]). Off by default: in a game the pointer reaches the
    /// top all the time, and the bar would keep coming out over it. Alt pressed and released
    /// shows the bar whatever this says, so minimize and close stay in reach. Settings stored
    /// before the choice existed read as off.
    #[serde(default)]
    pub top_edge_reveal: bool,
}

impl Default for FullScreenDefaults {
    fn default() -> FullScreenDefaults {
        FullScreenDefaults {
            fullscreen: FullScreenPlace::Screen,
            immersive: FullScreenPlace::Window,
            top_edge_reveal: false,
        }
    }
}

impl FullScreenDefaults {
    /// These choices with each part left to the default ([`FullScreenPlace::Default`]) as
    /// the window layer's own default for it, so neither part is ever `Default`.
    pub fn resolved(self) -> FullScreenDefaults {
        let builtin = FullScreenDefaults::default();
        FullScreenDefaults {
            fullscreen: self.fullscreen.or(builtin.fullscreen),
            immersive: self.immersive.or(builtin.immersive),
            top_edge_reveal: self.top_edge_reveal,
        }
    }

    /// The choices a local API message carries.
    pub fn from_wire(defaults: Option<&types::FullScreenDefaults>) -> FullScreenDefaults {
        let Some(defaults) = defaults else {
            return FullScreenDefaults::default();
        };
        FullScreenDefaults {
            fullscreen: FullScreenPlace::from_wire(defaults.fullscreen),
            immersive: FullScreenPlace::from_wire(defaults.immersive),
            top_edge_reveal: defaults.top_edge_reveal,
        }
        .resolved()
    }

    /// The local API message that carries these choices.
    pub fn to_wire(self) -> types::FullScreenDefaults {
        let resolved = self.resolved();
        types::FullScreenDefaults {
            fullscreen: resolved.fullscreen.to_wire(),
            immersive: resolved.immersive.to_wire(),
            top_edge_reveal: resolved.top_edge_reveal,
        }
    }
}

/// Whether the full screen windows of an app show their title bar when the pointer reaches the
/// top edge of the screen: the app's own choice (`app`), else the user's choice for every app
/// (`defaults`), which is off unless the user turned it on.
pub fn top_edge_reveals(app: Option<&AppWindowSettings>, defaults: FullScreenDefaults) -> bool {
    app.and_then(|app| app.top_edge_reveal)
        .unwrap_or(defaults.top_edge_reveal)
}

/// The name the command line takes and prints for an app's choice: `default` (follow the
/// choice for every app), `on` or `off`.
pub fn top_edge_reveal_name(choice: Option<bool>) -> &'static str {
    match choice {
        None => "default",
        Some(true) => "on",
        Some(false) => "off",
    }
}

/// The app's choice `name` names, as [`top_edge_reveal_name`] gives it; `None` for a name it
/// never gives.
pub fn top_edge_reveal_from_name(name: &str) -> Option<Option<bool>> {
    match name {
        "default" => Some(None),
        "on" => Some(Some(true)),
        "off" => Some(Some(false)),
        _ => None,
    }
}

fn top_edge_reveal_from_wire(value: i32) -> Option<bool> {
    match types::TopEdgeReveal::try_from(value) {
        Ok(types::TopEdgeReveal::On) => Some(true),
        Ok(types::TopEdgeReveal::Off) => Some(false),
        Ok(types::TopEdgeReveal::Default) | Err(_) => None,
    }
}

fn top_edge_reveal_to_wire(choice: Option<bool>) -> i32 {
    match choice {
        None => types::TopEdgeReveal::Default,
        Some(true) => types::TopEdgeReveal::On,
        Some(false) => types::TopEdgeReveal::Off,
    }
    .into()
}

/// Where a window shows a task whose app asks for `request`: the app's own choice for that
/// kind of request (`app`), else the user's choice for every app (`defaults`). `None` while
/// the app asks for no full screen. Never [`FullScreenPlace::Default`].
pub fn full_screen_place(
    request: FullScreenRequest,
    app: Option<&AppWindowSettings>,
    defaults: FullScreenDefaults,
) -> Option<FullScreenPlace> {
    let defaults = defaults.resolved();
    let (own, default) = match request {
        FullScreenRequest::None => return None,
        FullScreenRequest::Explicit => (app.map(|app| app.fullscreen), defaults.fullscreen),
        FullScreenRequest::BarsHidden => (app.map(|app| app.immersive), defaults.immersive),
    };
    Some(own.unwrap_or_default().or(default))
}

/// The user's window settings for every app that has any, with the full screen choices every
/// app follows unless it has its own: what a window manager reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppWindows {
    pub apps: Vec<AppWindowSettings>,
    pub defaults: FullScreenDefaults,
}

/// The largest start size accepted, in density-independent pixels in each direction: more
/// than any monitor shows at 100%.
pub const MAX_START_DP: u32 = 8192;

/// The most apps with settings kept for one user.
pub const MAX_APPS: usize = 4096;

/// One app's window settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppWindowSettings {
    pub package_name: String,
    /// Whether the app's windows keep the size they open at.
    #[serde(default)]
    pub fixed_size: bool,
    /// The size the app's windows open at, in density-independent pixels; `None` opens them
    /// at the size the guest gives the task.
    #[serde(default)]
    pub start_size_dp: Option<(u32, u32)>,
    /// How the app follows its window to a monitor of another scale.
    #[serde(default)]
    pub dpi_scaling: DpiScaling,
    /// Where the app's windows show a clear full screen request.
    #[serde(default)]
    pub fullscreen: FullScreenPlace,
    /// Where the app's windows show the app hiding both its bars alone.
    #[serde(default)]
    pub immersive: FullScreenPlace,
    /// Whether the app starts below the title bar: its content begins under the band, which
    /// the window paints itself, and the app has no top inset to handle. For an app whose top
    /// bar is squeezed or hidden under the unified title bar. `None` leaves it to the guest's
    /// choice for the app ([`starts_below_title_bar`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub below_title_bar: Option<bool>,
    /// Whether the app keeps its focus while another app's window has it ("keep game
    /// focus"): while its task stays visible, the guest does not tell it that it lost the
    /// focus, so a game that pauses when it loses the focus keeps running while the user works
    /// in another app's window. Keys and text still go only to the window that has the focus.
    /// The guest hears the list with `TaskRequest::CaptionCompat`. Off by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_focus: bool,
    /// Whether the app's full screen windows show their title bar when the pointer reaches the
    /// top edge. `None` follows the user's choice for every app
    /// ([`FullScreenDefaults::top_edge_reveal`], through [`top_edge_reveals`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_edge_reveal: Option<bool>,
    /// Whether the user added the app to the Games page's list ("Add app"), which otherwise
    /// holds only the apps the guest says are games. It stays, across restarts of the
    /// subsystem, until the user removes the app from the list. Off by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_games_list: bool,
    /// Whether the app draws in the title bar: its tasks are treated as if the app had asked
    /// for a transparent caption bar background, as an app does on the guest's own desktop
    /// windows to put its tabs in the title bar, so its top bar moves up under the band and
    /// the empty space there drags the window. `None` leaves it to the guest's choice for the
    /// app ([`draws_in_title_bar`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_bar_contract: Option<bool>,
}

/// Whether the tasks of `package` draw in the title bar: the user's choice for the app
/// (`app`), else whether the guest's [`AppModel::title_bar_contract_by_default`](crate::guest_model::AppModel::title_bar_contract_by_default) lists it.
pub fn draws_in_title_bar(
    guest: &GuestModel,
    package: &str,
    app: Option<&AppWindowSettings>,
) -> bool {
    app.and_then(|app| app.title_bar_contract)
        .unwrap_or_else(|| guest.apps.title_bar_contract_by_default.contains(&package))
}

/// The packages whose tasks draw in the title bar, sorted, each once, from the user's settings
/// for every app (`apps`) and the guest's [`AppModel::title_bar_contract_by_default`](crate::guest_model::AppModel::title_bar_contract_by_default).
fn drawing_in_title_bar(guest: &GuestModel, apps: &[AppWindowSettings]) -> Vec<String> {
    let chosen = |package: &str| apps.iter().find(|app| app.package_name == package);
    let mut packages: Vec<String> = guest
        .apps
        .title_bar_contract_by_default
        .iter()
        .map(|package| package.to_string())
        .chain(apps.iter().map(|app| app.package_name.clone()))
        .filter(|package| draws_in_title_bar(guest, package, chosen(package)))
        .collect();
    packages.sort();
    packages.dedup();
    packages
}

/// The packages whose tasks draw in the title bar with the contract forced, sorted, each once:
/// what the guest is told as such. An app of the guest's [`AppModel::desktop_caption_apps`](crate::guest_model::AppModel::desktop_caption_apps) is
/// never among them ([`desktop_caption_packages`]).
pub fn title_bar_contract_packages(guest: &GuestModel, apps: &[AppWindowSettings]) -> Vec<String> {
    drawing_in_title_bar(guest, apps)
        .into_iter()
        .filter(|package| !guest.apps.desktop_caption_apps.contains(&package.as_str()))
        .collect()
}

/// The packages whose tasks draw in the title bar by the desktop caption contract themselves,
/// sorted, each once: the apps of the guest's [`AppModel::desktop_caption_apps`](crate::guest_model::AppModel::desktop_caption_apps) that draw in
/// the title bar. Their tasks get the caption bar insets of the guest's own desktop windows.
pub fn desktop_caption_packages(guest: &GuestModel, apps: &[AppWindowSettings]) -> Vec<String> {
    drawing_in_title_bar(guest, apps)
        .into_iter()
        .filter(|package| guest.apps.desktop_caption_apps.contains(&package.as_str()))
        .collect()
}

/// Whether a task of `package` starts below the title bar: the user's choice for the app
/// (`app`), else whether the guest's [`AppModel::below_title_bar_by_default`](crate::guest_model::AppModel::below_title_bar_by_default) lists it.
pub fn starts_below_title_bar(
    guest: &GuestModel,
    package: &str,
    app: Option<&AppWindowSettings>,
) -> bool {
    app.and_then(|app| app.below_title_bar)
        .unwrap_or_else(|| guest.apps.below_title_bar_by_default.contains(&package))
}

/// The packages whose tasks start below the title bar, sorted, each once: what the guest is
/// told, from the user's settings for every app (`apps`) and the guest's
/// [`AppModel::below_title_bar_by_default`](crate::guest_model::AppModel::below_title_bar_by_default).
pub fn below_title_bar_packages(guest: &GuestModel, apps: &[AppWindowSettings]) -> Vec<String> {
    let chosen = |package: &str| apps.iter().find(|app| app.package_name == package);
    let mut packages: Vec<String> = guest
        .apps
        .below_title_bar_by_default
        .iter()
        .map(|package| package.to_string())
        .chain(apps.iter().map(|app| app.package_name.clone()))
        .filter(|package| starts_below_title_bar(guest, package, chosen(package)))
        .collect();
    packages.sort();
    packages.dedup();
    packages
}

impl AppWindowSettings {
    /// Whether these are the defaults, which need no entry.
    pub fn is_default(&self) -> bool {
        !self.fixed_size
            && self.start_size_dp.is_none()
            && self.dpi_scaling == DpiScaling::Auto
            && self.fullscreen == FullScreenPlace::Default
            && self.immersive == FullScreenPlace::Default
            && self.below_title_bar.is_none()
            && !self.keep_focus
            && self.title_bar_contract.is_none()
            && self.top_edge_reveal.is_none()
            && !self.in_games_list
    }

    /// Checks the settings, as a client sent them: the package must be a package name of the
    /// guest's ([`AppModel::is_valid_package`](crate::guest_model::AppModel::is_valid_package)), and a start size at least the smallest window
    /// and at most [`MAX_START_DP`].
    pub fn checked(self, guest: &GuestModel) -> Result<AppWindowSettings, String> {
        if !guest.apps.is_valid_package(&self.package_name) {
            return Err(format!(
                "{:?} is not an {} package name",
                self.package_name, guest.name
            ));
        }
        if let Some((width, height)) = self.start_size_dp {
            let min_client_dp = guest.display.min_client_dp;
            let fits = |length: u32| (min_client_dp..=MAX_START_DP).contains(&length);
            if !fits(width) || !fits(height) {
                return Err(format!(
                    "a start size of {width} x {height} is not between {min_client_dp} and \
                     {MAX_START_DP} in each direction"
                ));
            }
        }
        Ok(self)
    }

    /// The settings a local API message carries; a start size of 0 by 0 is none.
    pub fn from_wire(guest: &GuestModel, app: &types::AppWindowSettings) -> AppWindowSettings {
        AppWindowSettings {
            package_name: app.package_name.clone(),
            fixed_size: app.fixed_size,
            start_size_dp: (app.start_width_dp > 0 || app.start_height_dp > 0)
                .then_some((app.start_width_dp, app.start_height_dp)),
            dpi_scaling: DpiScaling::from_wire(app.dpi_scaling),
            fullscreen: FullScreenPlace::from_wire(app.fullscreen),
            immersive: FullScreenPlace::from_wire(app.immersive),
            // The wire carries the switch as it works. On is a choice; off is one only for an
            // app the guest would start below the title bar on its own.
            below_title_bar: (app.below_title_bar
                != guest
                    .apps
                    .below_title_bar_by_default
                    .contains(&app.package_name.as_str()))
            .then_some(app.below_title_bar),
            keep_focus: app.keep_focus,
            // As for the switch above: a choice only where it differs from the guest's own.
            title_bar_contract: (app.title_bar_contract
                != guest
                    .apps
                    .title_bar_contract_by_default
                    .contains(&app.package_name.as_str()))
            .then_some(app.title_bar_contract),
            top_edge_reveal: top_edge_reveal_from_wire(app.top_edge_reveal),
            in_games_list: app.in_games_list,
        }
    }

    /// The local API message that carries these settings.
    pub fn to_wire(&self, guest: &GuestModel) -> types::AppWindowSettings {
        let (start_width_dp, start_height_dp) = self.start_size_dp.unwrap_or((0, 0));
        types::AppWindowSettings {
            package_name: self.package_name.clone(),
            fixed_size: self.fixed_size,
            start_width_dp,
            start_height_dp,
            dpi_scaling: self.dpi_scaling.to_wire(),
            fullscreen: self.fullscreen.to_wire(),
            immersive: self.immersive.to_wire(),
            below_title_bar: starts_below_title_bar(guest, &self.package_name, Some(self)),
            keep_focus: self.keep_focus,
            title_bar_contract: draws_in_title_bar(guest, &self.package_name, Some(self)),
            top_edge_reveal: top_edge_reveal_to_wire(self.top_edge_reveal),
            in_games_list: self.in_games_list,
        }
    }
}

/// The packages that keep their focus while another app's window has it, sorted, each once:
/// what the guest is told.
pub fn keep_focus_packages(apps: &[AppWindowSettings]) -> Vec<String> {
    let mut packages: Vec<String> = apps
        .iter()
        .filter(|app| app.keep_focus)
        .map(|app| app.package_name.clone())
        .collect();
    packages.sort();
    packages.dedup();
    packages
}

/// `apps` with `app` in place of its package's entry: removed when `app` has the defaults,
/// otherwise added or replaced. The list stays sorted by package name.
pub fn replace(
    apps: &[AppWindowSettings],
    app: AppWindowSettings,
) -> Result<Vec<AppWindowSettings>, String> {
    let mut list: Vec<AppWindowSettings> = apps
        .iter()
        .filter(|known| known.package_name != app.package_name)
        .cloned()
        .collect();
    if !app.is_default() {
        if list.len() >= MAX_APPS {
            return Err(format!(
                "window settings are kept for {MAX_APPS} apps at most; reset another app's first"
            ));
        }
        list.push(app);
    }
    list.sort_by(|a, b| a.package_name.cmp(&b.package_name));
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guest_model::TEST_GUEST;

    fn notes(fixed_size: bool, start: Option<(u32, u32)>) -> AppWindowSettings {
        AppWindowSettings {
            package_name: "com.example.notes".into(),
            fixed_size,
            start_size_dp: start,
            ..AppWindowSettings::default()
        }
    }
    #[test]
    fn fr4_an_explicit_app_choice_always_takes_the_density() {
        assert_eq!(DpiScaling::Auto.mode(&TEST_GUEST, true), ScalingMode::App);
        assert_eq!(
            DpiScaling::Auto.mode(&TEST_GUEST, false),
            ScalingMode::System
        );
        assert_eq!(DpiScaling::App.mode(&TEST_GUEST, true), ScalingMode::App);
        // The user chose to stay sharp: the guest recreates the activity and restores its state.
        assert_eq!(DpiScaling::App.mode(&TEST_GUEST, false), ScalingMode::App);
        assert_eq!(
            DpiScaling::System.mode(&TEST_GUEST, false),
            ScalingMode::System
        );
        assert_eq!(
            DpiScaling::System.mode(&TEST_GUEST, true),
            ScalingMode::System
        );
    }

    #[test]
    fn fr4_forced_works_as_system_on_an_image_that_would_relaunch_the_app() {
        for handles in [false, true] {
            assert_eq!(
                DpiScaling::SystemForced.mode_on(&TEST_GUEST, "com.example.notes", handles, false),
                ScalingMode::System
            );
        }
        assert!(!DpiScaling::SystemForced.forced_on(&TEST_GUEST, "com.example.notes", false));
    }

    #[test]
    fn fr4_the_dpi_scaling_choice_is_stored_with_the_other_window_settings() {
        for scaling in DpiScaling::ALL {
            assert_eq!(DpiScaling::from_name(scaling.name()), Some(scaling));
            let app = AppWindowSettings {
                dpi_scaling: scaling,
                ..notes(false, None)
            };
            assert_eq!(
                AppWindowSettings::from_wire(&TEST_GUEST, &app.to_wire(&TEST_GUEST)),
                app
            );
            let stored = serde_json::to_string(&app).unwrap();
            assert_eq!(
                serde_json::from_str::<AppWindowSettings>(&stored).unwrap(),
                app
            );
            // Any choice but the default is an entry of its own.
            assert_eq!(app.is_default(), scaling == DpiScaling::Auto);
        }
        assert_eq!(DpiScaling::from_name("enhanced"), None);
        // Settings stored before the choice existed read as auto.
        let old: AppWindowSettings =
            serde_json::from_str(r#"{"package_name":"com.example.notes","fixed_size":true}"#)
                .unwrap();
        assert_eq!(old.dpi_scaling, DpiScaling::Auto);
        assert_eq!(
            serde_json::to_value(DpiScaling::SystemForced).unwrap(),
            "system-forced"
        );
    }

    #[test]
    fn fr30_each_kind_of_full_screen_request_follows_its_setting() {
        use FullScreenPlace::{Screen, Window};
        let builtin = FullScreenDefaults::default();
        // A clear request fills the screen, and bars hidden alone stays in the window.
        assert_eq!(
            full_screen_place(FullScreenRequest::Explicit, None, builtin),
            Some(Screen)
        );
        assert_eq!(
            full_screen_place(FullScreenRequest::BarsHidden, None, builtin),
            Some(Window)
        );
        assert_eq!(
            full_screen_place(FullScreenRequest::None, None, builtin),
            None
        );
        // Each part of the setting moves its own kind only.
        let swapped = FullScreenDefaults {
            fullscreen: Window,
            immersive: Screen,
            ..builtin
        };
        assert_eq!(
            full_screen_place(FullScreenRequest::Explicit, None, swapped),
            Some(Window)
        );
        assert_eq!(
            full_screen_place(FullScreenRequest::BarsHidden, None, swapped),
            Some(Screen)
        );
        // A part left to the default is the window layer's own default, never "default".
        let unset = FullScreenDefaults {
            fullscreen: FullScreenPlace::Default,
            immersive: FullScreenPlace::Default,
            ..builtin
        };
        assert_eq!(unset.resolved(), builtin);
        assert_eq!(
            FullScreenDefaults::from_wire(Some(&unset.to_wire())),
            builtin
        );
        assert_eq!(FullScreenDefaults::from_wire(None), builtin);
        assert_eq!(
            FullScreenDefaults::from_wire(Some(&swapped.to_wire())),
            swapped
        );
    }

    #[test]
    fn fr30_an_apps_full_screen_choice_wins_over_the_default() {
        use FullScreenPlace::{Screen, Window};
        let video = AppWindowSettings {
            fullscreen: Window,
            immersive: Screen,
            ..notes(false, None)
        };
        let builtin = FullScreenDefaults::default();
        assert_eq!(
            full_screen_place(FullScreenRequest::Explicit, Some(&video), builtin),
            Some(Window)
        );
        assert_eq!(
            full_screen_place(FullScreenRequest::BarsHidden, Some(&video), builtin),
            Some(Screen)
        );
        // An app that follows the default for one part follows the default there.
        let half = AppWindowSettings {
            immersive: FullScreenPlace::Default,
            ..video.clone()
        };
        assert_eq!(
            full_screen_place(FullScreenRequest::BarsHidden, Some(&half), builtin),
            Some(Window)
        );
        // The choices are kept like the other window settings, and only the defaults need no
        // entry.
        for place in FullScreenPlace::ALL {
            assert_eq!(FullScreenPlace::from_name(place.name()), Some(place));
            let app = AppWindowSettings {
                fullscreen: place,
                immersive: place,
                ..notes(false, None)
            };
            assert_eq!(
                AppWindowSettings::from_wire(&TEST_GUEST, &app.to_wire(&TEST_GUEST)),
                app
            );
            let stored = serde_json::to_string(&app).unwrap();
            assert_eq!(
                serde_json::from_str::<AppWindowSettings>(&stored).unwrap(),
                app
            );
            assert_eq!(app.is_default(), place == FullScreenPlace::Default);
        }
        assert_eq!(FullScreenPlace::from_name("monitor"), None);
        // Settings stored before the choice existed follow the default.
        let old: AppWindowSettings =
            serde_json::from_str(r#"{"package_name":"com.example.notes","fixed_size":true}"#)
                .unwrap();
        assert_eq!(old.fullscreen, FullScreenPlace::Default);
        assert_eq!(old.immersive, FullScreenPlace::Default);
    }

    #[test]
    fn fr30_the_top_edge_reveal_is_off_by_default_with_a_per_app_override() {
        let builtin = FullScreenDefaults::default();
        // Off for every app until the user turns it on.
        assert!(!builtin.top_edge_reveal);
        assert!(!top_edge_reveals(None, builtin));
        assert!(!top_edge_reveals(Some(&notes(false, None)), builtin));
        let everyone = FullScreenDefaults {
            top_edge_reveal: true,
            ..builtin
        };
        assert!(top_edge_reveals(None, everyone));
        assert!(top_edge_reveals(Some(&notes(false, None)), everyone));
        // An app's own choice wins over the choice for every app, either way.
        let on = AppWindowSettings {
            top_edge_reveal: Some(true),
            ..notes(false, None)
        };
        let off = AppWindowSettings {
            top_edge_reveal: Some(false),
            ..notes(false, None)
        };
        assert!(top_edge_reveals(Some(&on), builtin));
        assert!(!top_edge_reveals(Some(&off), everyone));
        // Each choice is an entry of its own, and survives the wire and the stored file.
        for app in [on.clone(), off.clone()] {
            assert!(!app.is_default());
            assert_eq!(
                AppWindowSettings::from_wire(&TEST_GUEST, &app.to_wire(&TEST_GUEST)),
                app
            );
            let stored = serde_json::to_string(&app).unwrap();
            assert_eq!(
                serde_json::from_str::<AppWindowSettings>(&stored).unwrap(),
                app
            );
        }
        // Following the default needs no entry and writes nothing.
        let follows = notes(false, None);
        assert!(follows.is_default());
        assert_eq!(
            AppWindowSettings::from_wire(&TEST_GUEST, &follows.to_wire(&TEST_GUEST)),
            follows
        );
        assert!(!serde_json::to_string(&follows)
            .unwrap()
            .contains("top_edge_reveal"));
        assert!(replace(&replace(&[], on).unwrap(), follows)
            .unwrap()
            .is_empty());
        // The names the command line takes.
        for choice in [None, Some(true), Some(false)] {
            assert_eq!(
                top_edge_reveal_from_name(top_edge_reveal_name(choice)),
                Some(choice)
            );
        }
        assert_eq!(top_edge_reveal_from_name("always"), None);
        // The choice for every app survives the wire, is kept by resolving the other parts,
        // and reads as off from settings and messages that came before it.
        assert_eq!(
            FullScreenDefaults::from_wire(Some(&everyone.to_wire())),
            everyone
        );
        assert_eq!(everyone.resolved(), everyone);
        let stored = serde_json::to_string(&everyone).unwrap();
        assert_eq!(
            serde_json::from_str::<FullScreenDefaults>(&stored).unwrap(),
            everyone
        );
        let old: FullScreenDefaults =
            serde_json::from_str(r#"{"fullscreen":"screen","immersive":"window"}"#).unwrap();
        assert_eq!(old, builtin);
        let old: AppWindowSettings =
            serde_json::from_str(r#"{"package_name":"com.example.notes","fixed_size":true}"#)
                .unwrap();
        assert_eq!(old.top_edge_reveal, None);
    }

    #[test]
    fn fr30_the_below_title_bar_switch_is_stored_with_the_other_window_settings() {
        let on = AppWindowSettings {
            below_title_bar: Some(true),
            ..notes(false, None)
        };
        // On is an entry of its own, and survives the wire and the stored file.
        assert!(!on.is_default());
        assert!(on.to_wire(&TEST_GUEST).below_title_bar);
        assert_eq!(
            AppWindowSettings::from_wire(&TEST_GUEST, &on.to_wire(&TEST_GUEST)),
            on
        );
        let stored = serde_json::to_string(&on).unwrap();
        assert_eq!(
            serde_json::from_str::<AppWindowSettings>(&stored).unwrap(),
            on
        );
        assert!(starts_below_title_bar(
            &TEST_GUEST,
            "com.example.notes",
            Some(&on)
        ));
        // Off is the default: no entry, nothing set on the wire, nothing in the file.
        let off = notes(false, None);
        assert!(off.is_default());
        assert!(!off.to_wire(&TEST_GUEST).below_title_bar);
        assert_eq!(
            AppWindowSettings::from_wire(&TEST_GUEST, &off.to_wire(&TEST_GUEST)),
            off
        );
        assert!(!serde_json::to_string(&off)
            .unwrap()
            .contains("below_title_bar"));
        assert!(!starts_below_title_bar(
            &TEST_GUEST,
            "com.example.notes",
            Some(&off)
        ));
        assert!(!starts_below_title_bar(
            &TEST_GUEST,
            "com.example.notes",
            None
        ));
        // Turned off again, the app's entry goes with it.
        let list = replace(&[], on.clone()).unwrap();
        assert_eq!(list, vec![on]);
        assert!(replace(&list, off).unwrap().is_empty());
        // Settings stored before the switch existed read as off.
        let old: AppWindowSettings =
            serde_json::from_str(r#"{"package_name":"com.example.notes","fixed_size":true}"#)
                .unwrap();
        assert_eq!(old.below_title_bar, None);
        assert!(!starts_below_title_bar(
            &TEST_GUEST,
            "com.example.notes",
            Some(&old)
        ));
    }

    #[test]
    fn fr44_keep_game_focus_is_off_for_every_app_by_default() {
        // An app with no entry, a fresh entry, and settings stored before the switch existed.
        assert!(!AppWindowSettings::default().keep_focus);
        assert!(!notes(true, None).keep_focus);
        let old: AppWindowSettings =
            serde_json::from_str(r#"{"package_name":"com.example.notes","fixed_size":true}"#)
                .unwrap();
        assert!(!old.keep_focus);
        assert!(keep_focus_packages(&[]).is_empty());
        assert!(keep_focus_packages(&[notes(true, Some((400, 700))), old]).is_empty());
    }

    #[test]
    fn fr44_keep_game_focus_is_stored_with_the_other_window_settings() {
        let on = AppWindowSettings {
            keep_focus: true,
            ..notes(false, None)
        };
        // On is an entry of its own, and survives the wire and the stored file, so it holds
        // across a restart of the subsystem.
        assert!(!on.is_default());
        assert!(on.to_wire(&TEST_GUEST).keep_focus);
        assert_eq!(
            AppWindowSettings::from_wire(&TEST_GUEST, &on.to_wire(&TEST_GUEST)),
            on
        );
        let stored = serde_json::to_string(&on).unwrap();
        assert_eq!(
            serde_json::from_str::<AppWindowSettings>(&stored).unwrap(),
            on
        );
        // Off is the default: no entry, nothing on the wire, nothing in the file.
        let off = notes(false, None);
        assert!(!off.to_wire(&TEST_GUEST).keep_focus);
        assert!(!serde_json::to_string(&off).unwrap().contains("keep_focus"));
        let list = replace(&[], on.clone()).unwrap();
        assert_eq!(list, vec![on]);
        assert!(replace(&list, off).unwrap().is_empty());
    }

    #[test]
    fn fr44_the_window_manager_follows_the_apps_switched_on() {
        let app = |package: &str, keep_focus: bool| AppWindowSettings {
            package_name: package.into(),
            fixed_size: true,
            keep_focus,
            ..AppWindowSettings::default()
        };
        assert_eq!(
            keep_focus_packages(&[
                app("com.ustwo.monumentvalley", true),
                app("com.example.notes", false),
                app("com.example.chess", true),
            ]),
            vec![
                "com.example.chess".to_string(),
                "com.ustwo.monumentvalley".to_string()
            ]
        );
    }

    #[test]
    fn fr30_an_apps_settings_replace_its_entry_and_the_defaults_remove_it() {
        let list = replace(&[], notes(true, None)).unwrap();
        assert_eq!(list, vec![notes(true, None)]);
        let list = replace(&list, notes(false, Some((400, 700)))).unwrap();
        assert_eq!(list, vec![notes(false, Some((400, 700)))]);
        assert!(replace(&list, notes(false, None)).unwrap().is_empty());
    }

    #[test]
    fn fr30_a_start_size_must_be_one_a_window_can_have() {
        assert!(notes(false, Some((400, 700))).checked(&TEST_GUEST).is_ok());
        assert!(notes(false, Some((100, 700))).checked(&TEST_GUEST).is_err());
        assert!(notes(false, Some((400, 9000)))
            .checked(&TEST_GUEST)
            .is_err());
        let bad = AppWindowSettings {
            package_name: "..\\evil".into(),
            ..notes(true, None)
        };
        assert!(bad.checked(&TEST_GUEST).is_err());
    }

    #[test]
    fn fr30_a_start_size_of_zero_on_the_wire_is_none() {
        let wire = notes(true, None).to_wire(&TEST_GUEST);
        assert_eq!((wire.start_width_dp, wire.start_height_dp), (0, 0));
        assert_eq!(
            AppWindowSettings::from_wire(&TEST_GUEST, &wire),
            notes(true, None)
        );
        let wire = notes(false, Some((500, 800))).to_wire(&TEST_GUEST);
        assert_eq!(
            AppWindowSettings::from_wire(&TEST_GUEST, &wire),
            notes(false, Some((500, 800)))
        );
    }

    /// A guest whose app names are two or more parts of ASCII letters.
    fn letters(name: &str) -> bool {
        let parts: Vec<&str> = name.split('.').collect();
        parts.len() >= 2
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphabetic()))
    }

    #[test]
    fn nfr5_an_app_name_takes_the_guests_rule_and_no_device_name() {
        assert!(is_valid_package(letters, "com.example"));
        assert!(!is_valid_package(letters, "com"));
        assert!(!is_valid_package(letters, "con.example"));
        assert!(is_valid_package(letters, "lpt.example"));
        assert!(!is_valid_package(|_| true, "COM1.x"));
        assert!(!is_valid_package(|_| true, "nul"));
        assert!(is_valid_package(|_| true, "com10.x"));
    }
}

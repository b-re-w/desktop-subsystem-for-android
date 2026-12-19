//! The app window host: the program that owns an Android app's task windows.
//!
//! Each app runs its own copy of this program, named and drawn as the app (see
//! [`crate::app_exe`]), so Task Manager and the taskbar show the app as itself. It connects to
//! the window manager in the same session, says which app it shows, opens the windows the
//! window manager asks for ([`window`]), and shows the frames the window manager tells it of.
//! It makes no Direct3D device and no DXGI factory, which would cost each app process tens of
//! MiB of driver memory: the window manager owns each window's swapchains and copies each
//! frame into them on its own device, when this process asks ([`SurfaceLink`]), and this
//! process shows them in its windows' DirectComposition visuals through the surface handles
//! the window manager places in it. Each frame is answered once it has been copied out, so the
//! renderer may write the task's texture again. It ends when the window manager closes the
//! connection after the app's last window closed.
//!
//! A window manager that crashes or restarts does not take the windows with it. They keep their
//! last frame and their taskbar entries, and this process dials the new window manager and says
//! which app it shows again (`window_reconnect`). The new window manager learns the app's tasks
//! from Android, shows the windows, and sends the next frames. The windows close when no window
//! manager comes back in time, or when Android has no task for them.

pub mod accessibility;
pub mod apk_install;
pub use dsx_window::app_window::caption;
pub mod drag_source;
pub mod drop_target;
pub mod host_file;
pub use dsx_window::app_window::ime;
pub use dsx_window::app_window::key_mapping;
pub use dsx_window::app_window::keys;
pub mod launch;
pub use dsx_window::app_window::live_icon;
pub mod messages;
pub use dsx_window::app_window::overlay;
pub use dsx_window::app_window::pointer;
pub use dsx_window::app_window::pointer_lock;
pub use dsx_window::app_window::screenshot;
pub use dsx_window::app_window::splash;
pub mod starting_splash;
pub use dsx_window::app_window::system_menu;
pub use dsx_window::app_window::text_store;
pub use dsx_window::app_window::thumb_bar;
pub mod tsf;
pub use dsx_window::app_window::window;
pub use dsx_window::app_window::window_menu;

use std::sync::{Arc, Mutex};

use dsa_protocol::window_host::types::Attach;
use dsa_transport::Connector;

use self::window::{OpenWindow, UiSetup};
use crate::compositor::log::{note, CompositorLogger};
use crate::compositor::tasks::serve_window_input;
pub use dsx_window::app_window::host::{run_host, HostRun, UiLinks};

/// The build the window host names itself by to the window manager.
const BUILD: &str = "dsa-app-window";

/// The argument the window manager starts a window host with. Without it, the user started
/// it (from the Start menu, say), and the app is started in Android if it has no task yet.
pub const STARTED_BY_WINDOW_MANAGER: &str = "--started-by-window-manager";

/// The argument that names the app, for the installed window host, whose file name is not
/// a package's.
pub use dsa_host_core::compositor::window_hosts::PACKAGE_ARGUMENT;

/// The argument that names the pipe to dial instead of this session's window manager's, for
/// tests.
pub const PIPE_ARGUMENT: &str = "--pipe";

pub use dsa_host_core::compositor::window_hosts::argument;

/// The raw data resources DSA's app window programs carry the app's icons in.
pub const DSA_PROGRAM_ICONS: splash::ProgramIcons = splash::ProgramIcons {
    splash: dsa_exe_resources::SPLASH_ICON_ID,
    caption: dsa_exe_resources::CAPTION_ICON_ID,
};

/// What DSA's app windows look like and are called.
/// The build the window host names itself by when it watches and saves the key maps.
const KEY_MAP_BUILD: &str = "dsa-app-window key map";

pub const DSA_APP_WINDOW_LOOKS: dsx_window::app_window::AppWindowLooks =
    dsx_window::app_window::AppWindowLooks {
        window: &crate::compositor::present::DSA_WINDOW_LOOKS,
        tree: &crate::ui_automation::DSA_TREE_LOOKS,
        icons: DSA_PROGRAM_ICONS,
    };

/// Which app a window host shows: the one `--package` names, else the package its folder is
/// named after (`apps\<package>\<Label>.exe`), else the package its file is named after, as
/// a program of the earlier layout (`apps\<package>.exe`) is. `None` when none names a valid
/// package.
pub fn package_of(program: &std::path::Path, args: &[String]) -> Option<String> {
    use dsa_host_core::compositor::window_hosts::{is_valid_package, package_argument};
    if let Some(named) = package_argument(args) {
        return named;
    }
    let folder = program
        .parent()
        .and_then(|dir| dir.file_name())
        .and_then(|name| name.to_str());
    let stem = program.file_stem().and_then(|stem| stem.to_str());
    [folder, stem]
        .into_iter()
        .flatten()
        .find(|package| is_valid_package(package))
        .map(str::to_string)
}

/// Gives this process the app's own AppUserModelID, the one its Start menu shortcut carries,
/// so the taskbar groups the app's windows on one button with the app's icon, apart from
/// every other app, and pinning the button pins the shortcut.
pub fn use_app_user_model_id(package: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    let id = crate::start_menu::app_user_model_id(package);
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a NUL-terminated string, read during the call.
    let result = unsafe { SetCurrentProcessExplicitAppUserModelID(wide.as_ptr()) };
    if result < 0 {
        return Err(format!(
            "could not take the app ID {id} (error 0x{:08x}); the taskbar may group the app \
             with the window manager",
            result as u32
        ));
    }
    Ok(())
}

/// The AppUserModelID this process took, if it took one.
pub fn this_process_app_user_model_id() -> Option<String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::GetCurrentProcessExplicitAppUserModelID;
    // SAFETY: the shell allocates the string, which is read and then freed once.
    unsafe {
        let id = GetCurrentProcessExplicitAppUserModelID().ok()?;
        let text = id.to_string().ok();
        CoTaskMemFree(Some(id.0 as *const std::ffi::c_void));
        text
    }
}

/// What a window host is given to run.
pub struct HostSetup {
    /// The Android package of the app.
    pub package: String,
    /// Whether the user started it, rather than the window manager.
    pub launch: bool,
    /// With `launch`, the shortcut of the app to start rather than the app itself: a jump list
    /// task or a desktop shortcut started the program with `--shortcut <id>`.
    pub shortcut: Option<String>,
    /// Dials the window manager.
    pub connector: Box<dyn Connector>,
    /// Dials the service's local API, which the windows' pointer and key input go to directly, so
    /// it never waits on the window manager.
    pub input: Box<dyn Connector>,
    /// The process the window manager places the windows' surface handles in: this one.
    pub process_id: u32,
    pub logger: Option<Arc<CompositorLogger>>,
    /// Where the windows that are open are listed, for tests.
    pub listing: Arc<Mutex<Vec<OpenWindow>>>,
    /// Called on the windows' thread after each listing, for tests that wait on it. It must not
    /// block.
    pub listed: Option<window::Listed>,
    /// Called once, on the windows' thread, when the app's first window has opened: the
    /// window shown while Android started is closed from here. It must not block.
    pub first_window: Option<window::FirstWindow>,
    /// Dials the service's local API to watch a task's accessibility tree while a UI Automation
    /// client reads its window (see [`accessibility`]). `None` answers clients with an empty
    /// tree.
    pub accessibility: Option<accessibility::ApiConnect>,
}

/// Runs the window host until the window manager closes the connection. An error says why
/// it could not start.
pub fn run(setup: HostSetup) -> Result<(), String> {
    let HostSetup {
        package,
        launch,
        shortcut,
        connector,
        input,
        process_id,
        logger,
        listing,
        listed,
        first_window,
        accessibility,
    } = setup;
    let input_logger = logger.clone();
    let ui_logger = logger.clone();
    let ui_package = package.clone();
    run_host(HostRun {
        connector,
        attach: Attach {
            package_name: package,
            process_id,
            launch,
            shortcut_id: shortcut.unwrap_or_default(),
        },
        build: BUILD,
        guest: dsa_host_core::IDENTITY.guest,
        names: &crate::window_names::DSA_WINDOW_NAMES,
        logger,
        serve_input: Box::new(move |events, tasks| {
            serve_window_input(input, events, tasks, input_logger)
        }),
        ui: Box::new(move |links: UiLinks| {
            let log = ui_logger;
            UiSetup {
                report: links.report,
                input: links.input,
                surfaces: links.surfaces,
                presenters: links.presenters,
                logger: log.clone(),
                listing,
                listed,
                first_window,
                trees: accessibility.clone().map(|connect| {
                    Arc::new(accessibility::ServiceTaskTrees::new(connect))
                        as crate::ui_automation::AppTrees
                }),
                key_maps: accessibility.clone().map(|connect| {
                    Box::new(dsa_host_core::key_map_follow::ServiceFeed {
                        connect,
                        service: dsa_host_core::key_map_follow::ServiceKeyMaps {
                            build: KEY_MAP_BUILD,
                        },
                        // The watch is made again when the Service Control Manager says the
                        // service started.
                        starts: Box::new(crate::scm::ServiceStartWatch::new(
                            crate::scm::SERVICE_NAME,
                        )),
                    }) as Box<dyn dsa_host_core::key_map_follow::KeyMapFeed>
                }),
                key_map_model: &dsa_host_core::key_map::KEY_MAPS,
                looks: &DSA_APP_WINDOW_LOOKS,
                give_back_minimized: crate::compositor::trim::give_back_minimized,
                tasks: links.tasks.clone(),
                drops: accessibility.clone().map(|api| {
                    let log = log.clone();
                    drop_target::handler(
                        ui_package.clone(),
                        api,
                        Arc::new(move |line: &str| note(log.as_deref(), line)),
                    )
                }),
                drags: accessibility.clone().map(|api| {
                    let log = log.clone();
                    drag_source::starter(
                        Arc::new(drag_source::ServiceDrags::new(api)),
                        links.tasks.clone(),
                        Arc::new(move |line: &str| note(log.as_deref(), line)),
                        &crate::window_names::DSA_WINDOW_NAMES,
                    )
                }),
                package: ui_package,
                // Beside the apps' window programs, in the user's own DSA folder.
                places: crate::paths::UserRoot::current().map(|root| {
                    Arc::new(PlacesIn(root.apps())) as Arc<dyn dsx_window::records::AppPlaces>
                }),
            }
        }),
    })
}

/// What a window host remembers of its app, as files in a folder of the user's DSA folder.
pub struct PlacesIn(pub std::path::PathBuf);

impl dsx_window::records::AppPlaces for PlacesIn {
    fn closed_size(
        &self,
        package: &str,
    ) -> Option<dsa_host_core::compositor::window_monitor::ClosedSize> {
        dsa_host_core::compositor::window_monitor::remembered_closed_size(&self.0, package)
    }

    fn remember_closed_size(
        &self,
        package: &str,
        closed: dsa_host_core::compositor::window_monitor::ClosedSize,
    ) -> Result<(), String> {
        dsa_host_core::compositor::window_monitor::remember_closed_size(&self.0, package, closed)
    }

    fn monitor(&self, package: &str) -> Option<String> {
        dsa_host_core::compositor::window_monitor::remembered_monitor(&self.0, package)
    }

    fn remember_monitor(&self, package: &str, id: &str) -> Result<(), String> {
        dsa_host_core::compositor::window_monitor::remember_monitor(&self.0, package, id)
    }

    fn overlay_plane(
        &self,
        package: &str,
    ) -> Option<dsa_host_core::compositor::overlay_windows::Anchor> {
        dsa_host_core::compositor::overlay_windows::remembered(&self.0, package)
    }

    fn remember_overlay_plane(
        &self,
        package: &str,
        anchor: dsa_host_core::compositor::overlay_windows::Anchor,
    ) -> Result<(), String> {
        dsa_host_core::compositor::overlay_windows::remember(&self.0, package, anchor)
    }
}

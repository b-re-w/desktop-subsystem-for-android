//! What Android says of the installed apps, for a host whose apps have programs of their own there:
//! files named after the app, which its window and its processes run from.
//!
//! How such files are made is the host's ([`AppPrograms`]); a session passes on what it hears, as
//! it hears it ([`crate::session::Session::set_app_programs`]).

use std::any::Any;

use crate::tasks::AppInfo;

/// An installed app that no launcher lists: its processes run like any other's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unlisted {
    pub package: String,
    pub label: String,
}

/// The program an app's window runs from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowProgram {
    /// The program's file.
    pub program: String,
    /// Names the icon it shows.
    pub icon: String,
}

/// A window of an app that is about to open.
pub struct Opening {
    pub program: WindowProgram,
    /// The process its process is to be a child of, so that the host shows them with the app's
    /// others, by the host's number. 0 for none, and then `why` says why.
    pub parent: u32,
    pub why: String,
    /// While this is there, so is that process.
    pub kept: Box<dyn Any + Send>,
}

/// Who makes the programs of a user's apps. What the guest says of them is told on the thread that
/// hears the guest, so telling it waits for nothing.
pub trait AppPrograms: Send + Sync {
    /// A window of `app` is about to open: its name, and its icon as the window draws it.
    fn window_described(&self, app: &AppInfo);
    /// `app` is installed, and listed by a launcher.
    fn listed(&self, app: &AppInfo);
    /// The icon of an app that no launcher lists, before the list that names it.
    fn unlisted_icon(&self, package: &str, icon_png: Vec<u8>);
    /// These are installed, those of `listed` by package. Without `complete` there may be more.
    fn installed_are(&self, listed: &[String], unlisted: &[Unlisted], complete: bool);
    /// The program of `package`'s window, made first when it is not there. `Err` says why it has
    /// none.
    fn window_program(&self, package: &str) -> Result<WindowProgram, String>;
    /// A window of `package` opens now, for the window manager. `Err` as in
    /// [`Self::window_program`].
    fn window_opens(&self, package: &str) -> Result<Opening, String>;
    /// The process `process` of the user's is the one of `package`'s windows. Returns whether the
    /// app's other processes are shown with it.
    fn window_runs(&self, package: &str, process: u32) -> Result<bool, String>;
    /// Every shortcut the user has to `package` runs the program of its present name.
    fn shortcuts_followed(&self, package: &str) -> Result<(), String>;
}

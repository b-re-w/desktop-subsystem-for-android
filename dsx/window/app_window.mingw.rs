//! A task's window on Windows, as its app window program shows it.
//!
//! `accessibility` is the window's UI Automation tree, the guest task's nodes and the title bar's
//! buttons.
//! `caption` is the title bar a task window draws over its app.
//! `drag_source` carries files and text an app drags out of its window to the host as an OLE
//! drag, `drop_target` takes files dropped on the window, and `pointer` turns the window's mouse,
//! touch and pen messages into the guest's pointer events.
//! `keys` turns key messages into the guest's key events, `ime` and `tsf` carry text input
//! through the input method and the Text Services Framework, with `text_store` holding the
//! document they edit, and `pointer_lock` locks and confines the pointer for an app that asks.
//! `splash` is what a window shows before its app's first frame, `live_icon` the app's icon as
//! it changes while its windows are open, `thumb_bar` the media buttons under the window's
//! taskbar thumbnail, and `screenshot` takes a picture of the window's app.
//! `key_mapping` turns keys into touches on the app's window by the user's key map, and
//! `system_menu` and `window_menu` are the window's menu, Windows' items and the guest's.

#[path = "app_window/accessibility.mingw.rs"]
pub mod accessibility;
#[path = "app_window/caption.mingw.rs"]
pub mod caption;
#[path = "app_window/drag_source.mingw.rs"]
pub mod drag_source;
#[path = "app_window/drop_target.mingw.rs"]
pub mod drop_target;
#[path = "app_window/ime.mingw.rs"]
pub mod ime;
#[path = "app_window/key_mapping.mingw.rs"]
pub mod key_mapping;
#[path = "app_window/keys.mingw.rs"]
pub mod keys;
#[path = "app_window/live_icon.mingw.rs"]
pub mod live_icon;
#[path = "app_window/pointer.mingw.rs"]
pub mod pointer;
#[path = "app_window/pointer_lock.mingw.rs"]
pub mod pointer_lock;
#[path = "app_window/screenshot.mingw.rs"]
pub mod screenshot;
#[path = "app_window/splash.mingw.rs"]
pub mod splash;
#[path = "app_window/system_menu.mingw.rs"]
pub mod system_menu;
#[path = "app_window/text_store.mingw.rs"]
pub mod text_store;
#[path = "app_window/thumb_bar.mingw.rs"]
pub mod thumb_bar;
#[path = "app_window/tsf.mingw.rs"]
pub mod tsf;
#[path = "app_window/window_menu.mingw.rs"]
pub mod window_menu;

/// What a subsystem's app windows look like and are called: the window code's names, the
/// display model and the theme ([`crate::compositor::present::WindowLooks`]), the guest their
/// UI Automation trees describe ([`crate::ui_automation::TreeLooks`]), and the resources a
/// window program carries its app's icons in.
#[derive(Clone, Copy)]
pub struct AppWindowLooks {
    pub window: &'static crate::compositor::present::WindowLooks,
    pub tree: &'static crate::ui_automation::TreeLooks,
    pub icons: splash::ProgramIcons,
}

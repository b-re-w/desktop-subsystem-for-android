//! A task's window on Windows, as its app window program shows it.
//!
//! `accessibility` is the window's UI Automation tree, the guest task's nodes and the title bar's
//! buttons.
//! `keys` turns key messages into the guest's key events, `ime` and `tsf` carry text input
//! through the input method and the Text Services Framework, with `text_store` holding the
//! document they edit, and `pointer_lock` locks and confines the pointer for an app that asks.
//! `splash` is what a window shows before its app's first frame, `live_icon` the app's icon as
//! it changes while its windows are open, `thumb_bar` the media buttons under the window's
//! taskbar thumbnail, and `screenshot` takes a picture of the window's app.

#[path = "app_window/accessibility.mingw.rs"]
pub mod accessibility;
#[path = "app_window/ime.mingw.rs"]
pub mod ime;
#[path = "app_window/keys.mingw.rs"]
pub mod keys;
#[path = "app_window/live_icon.mingw.rs"]
pub mod live_icon;
#[path = "app_window/pointer_lock.mingw.rs"]
pub mod pointer_lock;
#[path = "app_window/screenshot.mingw.rs"]
pub mod screenshot;
#[path = "app_window/splash.mingw.rs"]
pub mod splash;
#[path = "app_window/text_store.mingw.rs"]
pub mod text_store;
#[path = "app_window/thumb_bar.mingw.rs"]
pub mod thumb_bar;
#[path = "app_window/tsf.mingw.rs"]
pub mod tsf;

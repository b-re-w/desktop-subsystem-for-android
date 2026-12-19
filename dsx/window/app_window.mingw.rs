//! A task's window on Windows, as its app window program shows it: what passes from the user to
//! the guest through it.
//!
//! `keys` turns key messages into the guest's key events, `ime` and `tsf` carry text input
//! through the input method and the Text Services Framework, with `text_store` holding the
//! document they edit, and `pointer_lock` locks and confines the pointer for an app that asks.

#[path = "app_window/ime.mingw.rs"]
pub mod ime;
#[path = "app_window/keys.mingw.rs"]
pub mod keys;
#[path = "app_window/pointer_lock.mingw.rs"]
pub mod pointer_lock;
#[path = "app_window/text_store.mingw.rs"]
pub mod text_store;
#[path = "app_window/tsf.mingw.rs"]
pub mod tsf;
